import AVFoundation

/// The audio render callback only drains preallocated PCM. Network, Rust mutexes,
/// Apple decoders and allocation all stay off the render thread.
final class RadioOutput {
    static let rate = 48_000
    static let format = AVAudioFormat(standardFormatWithSampleRate: Double(rate), channels: 2)!
    private let engine = AVAudioEngine()
    private let fifo = PCMQueue()
    private let decodeQueue = DispatchQueue(label: "peach.radio.decode", qos: .userInitiated)
    private let timer: DispatchSourceTimer
    private let feed: Feed

    init(ring: RadioRing) {
        let fifo = self.fifo
        let source = AVAudioSourceNode(format: Self.format) { silence, _, frames, output in
            fifo.render(silence, Int(frames), output)
            return noErr
        }
        engine.attach(source)
        engine.connect(source, to: engine.mainMixerNode, format: Self.format)
        feed = Feed(ring: ring, fifo: fifo)
        timer = DispatchSource.makeTimerSource(queue: decodeQueue)
        timer.schedule(deadline: .now(), repeating: .milliseconds(30), leeway: .milliseconds(5))
        timer.setEventHandler { [feed] in feed.fill() }
        timer.resume()
    }

    deinit { timer.cancel(); engine.stop() }

    func start() throws {
        if !engine.isRunning { try engine.start() }
    }

    func pause(_ paused: Bool) { fifo.pause(paused) }

    /// nil follows the head of the stream; other times are UNIX epoch milliseconds.
    func seek(_ at: Int64?) { decodeQueue.async { [feed] in feed.seek(at) } }

    var positionLine: Int64? { fifo.positionLine }
    var failure: String? { fifo.failure }
    /// Stream audio, not silence, has gone to the output since this started.
    var rendered: Bool { fifo.rendered }
    /// Decoded audio from the playhead on is waiting to be heard: not just a position chosen.
    var buffered: Bool { fifo.count > 0 }

    private final class Feed: @unchecked Sendable {
        let ring: RadioRing
        let fifo: PCMQueue
        var readSequence: UInt64?
        var wanted: Int64?
        var trimLine: Int64?
        var decoder: RadioDecoder?
        var lastLine: Int64?
        var failed = false

        init(ring: RadioRing, fifo: PCMQueue) { self.ring = ring; self.fifo = fifo }

        func seek(_ at: Int64?) {
            wanted = at
            readSequence = nil
            trimLine = nil
            decoder = nil
            lastLine = nil
            failed = false
            fifo.reset()
        }

        func fill() {
            guard !failed, let span = ring.span() else { return }
            if readSequence == nil {
                let live = ring.liveEdge
                if wanted == nil && !live.primed { return }
                let target = min(span.live_ms, max(span.oldest_ms, wanted ?? (span.live_ms - live.delay)))
                trimLine = target - span.anchor_ms
                fifo.setPosition(trimLine)
                readSequence = ring.seek(target)
                // Feed one previous block to rebuild MP3's reservoir and prime AAC.
                readSequence = readSequence.map { $0 > 0 ? $0 - 1 : $0 }
            }
            // A cap on each tick leaves room for seek commands when a decoder is
            // warming up or its early packets have no samples yet.
            for _ in 0..<12 {
                guard fifo.count < RadioOutput.rate, let seq = readSequence, let block = ring.read(seq) else { return }
                do {
                    if block.needsDecoderReset(expecting: seq, after: lastLine) {
                        decoder = nil
                    }
                    if decoder == nil { decoder = try RadioDecoder(codec: block.codec, output: RadioOutput.format) }
                    let pcm = try decoder?.feed(block.bytes) ?? []
                    var lineFrames = block.line * Int64(RadioOutput.rate / 1_000)
                    for buf in pcm {
                        let trimFrames = (trimLine ?? block.line) * Int64(RadioOutput.rate / 1_000)
                        let skip = Int(max(0, min(Int64(buf.frameLength), trimFrames - lineFrames)))
                        fifo.append(buf, skip: skip, lineFrames: lineFrames)
                        lineFrames += Int64(buf.frameLength)
                    }
                    lastLine = block.line
                    readSequence = block.sequence + 1
                    if let trimLine, lineFrames >= trimLine * Int64(RadioOutput.rate / 1_000) { self.trimLine = nil }
                } catch {
                    failed = true
                    fifo.setFailure(error.localizedDescription)
                    return
                }
            }
        }
    }

    private final class PCMQueue: @unchecked Sendable {
        private let cap = RadioOutput.rate * 3
        private let left: UnsafeMutablePointer<Float>
        private let right: UnsafeMutablePointer<Float>
        private let markers: UnsafeMutablePointer<Int64>
        private let lock = NSLock()
        private var head = 0
        private var size = 0
        private var paused = false
        private var position: Int64?
        private var problem: String?
        private var renderedAny = false

        init() {
            left = .allocate(capacity: cap)
            right = .allocate(capacity: cap)
            markers = .allocate(capacity: cap)
            left.initialize(repeating: 0, count: cap)
            right.initialize(repeating: 0, count: cap)
            markers.initialize(repeating: 0, count: cap)
        }

        deinit { left.deallocate(); right.deallocate(); markers.deallocate() }

        var count: Int { lock.withLock { size } }
        var positionLine: Int64? { lock.withLock { position } }
        var failure: String? { lock.withLock { problem } }
        var rendered: Bool { lock.withLock { renderedAny } }

        func setPosition(_ line: Int64?) { lock.withLock { position = line } }
        func setFailure(_ message: String) { lock.withLock { problem = message } }
        func pause(_ value: Bool) { lock.withLock { paused = value } }
        func reset() { lock.withLock { size = 0; head = 0; position = nil; problem = nil } }

        func append(_ buffer: AVAudioPCMBuffer, skip: Int, lineFrames: Int64) {
            guard let data = buffer.floatChannelData else { return }
            lock.withLock {
                let frames = min(cap - size, Int(buffer.frameLength) - skip)
                var tail = (head + size) % cap
                for i in skip..<(skip + frames) {
                    left[tail] = data[0][i]
                    right[tail] = data[1][i]
                    markers[tail] = (lineFrames + Int64(i) + 1) / Int64(RadioOutput.rate / 1_000)
                    tail += 1
                    if tail == cap { tail = 0 }
                }
                size += frames
            }
        }

        func render(_ silence: UnsafeMutablePointer<ObjCBool>, _ frames: Int, _ raw: UnsafeMutablePointer<AudioBufferList>) {
            let buffers = UnsafeMutableAudioBufferListPointer(raw)
            // Bounded non-blocking acquisition: if the producer has the lock,
            // send silence rather than risk priority inversion on the render thread.
            let acquired = lock.try()
            defer { if acquired { lock.unlock() } }
            let n = acquired && !paused ? min(size, frames) : 0
            // Keep delivering the silent render stream while explicitly paused.
            silence.pointee = ObjCBool(n == 0 && !(acquired && paused))
            for (c, b) in buffers.enumerated() {
                guard let dst = b.mData?.assumingMemoryBound(to: Float.self) else { continue }
                if n > 0 {
                    let src = c == 0 ? left : right
                    let first = min(n, cap - head)
                    dst.update(from: src + head, count: first)
                    if first < n { (dst + first).update(from: src, count: n - first) }
                }
                if n < frames { (dst + n).update(repeating: 0, count: frames - n) }
            }
            if n > 0 {
                renderedAny = true
                position = markers[(head + n - 1) % cap]
                head = (head + n) % cap
                size -= n
            }
        }
    }
}
