import AVFoundation

/// Apple parses the compressed packets and their codec configuration, including
/// the SBR/PS extensions of HE-AAC. Nothing here assumes an AAC-LC core rate.
final class RadioDecoder {
    private var stream: AudioFileStreamID?
    private var decoder: AVAudioConverter?
    private var resampler: AVAudioConverter?
    private var pending = [AVAudioPCMBuffer]()
    private var failure: Error?
    let output: AVAudioFormat
    var sourceFormat: AudioStreamBasicDescription? { decoder?.inputFormat.streamDescription.pointee }

    init(codec: Int32, output: AVAudioFormat) throws {
        self.output = output
        let fileType = codec == 1 ? kAudioFileMP3Type : kAudioFileAAC_ADTSType
        let status = AudioFileStreamOpen(Unmanaged.passUnretained(self).toOpaque(), { _, _, _, _ in },
                                         { context, bytes, packets, data, details in
            Unmanaged<RadioDecoder>.fromOpaque(context).takeUnretainedValue()
                .receive(bytes: bytes, packets: packets, data: data, details: details)
        }, fileType, &stream)
        guard status == noErr else { throw RadioError.decode(status) }
    }

    deinit { if let stream { AudioFileStreamClose(stream) } }

    func feed(_ bytes: Data) throws -> [AVAudioPCMBuffer] {
        guard let stream else { throw RadioError.unsupported }
        let status = bytes.withUnsafeBytes { raw in
            AudioFileStreamParseBytes(stream, UInt32(raw.count), raw.baseAddress!, [])
        }
        if let failure { throw failure }
        guard status == noErr else { throw RadioError.decode(status) }
        defer { pending.removeAll(keepingCapacity: true) }
        return pending
    }

    private func configure(_ stream: AudioFileStreamID) throws -> AVAudioConverter {
        var asbd = AudioStreamBasicDescription()
        var size = UInt32(MemoryLayout.size(ofValue: asbd))
        let status = AudioFileStreamGetProperty(stream, kAudioFileStreamProperty_DataFormat, &size, &asbd)
        guard status == noErr else { throw RadioError.decode(status) }

        if AudioFileStreamGetPropertyInfo(stream, kAudioFileStreamProperty_FormatList, &size, nil) == noErr,
           size >= MemoryLayout<AudioFormatListItem>.stride, size <= 4096 {
            let count = Int(size) / MemoryLayout<AudioFormatListItem>.stride
            var formats = Array(repeating: AudioFormatListItem(), count: count)
            let ok = formats.withUnsafeMutableBytes { raw in
                AudioFileStreamGetProperty(stream, kAudioFileStreamProperty_FormatList, &size, raw.baseAddress!) == noErr
            }
            if ok {
                // Apple's ordering prefers the richest decodable format (HE-AAC v2,
                // then HE-AAC, then the LC core when those layers are available).
                let index = formats.withUnsafeMutableBytes { raw -> UInt32? in
                    var index: UInt32 = 0
                    var indexSize = UInt32(MemoryLayout<UInt32>.size)
                    let status = AudioFormatGetProperty(kAudioFormatProperty_FirstPlayableFormatFromList, size,
                                                        raw.baseAddress!, &indexSize, &index)
                    return status == noErr ? index : nil
                }
                if let index, formats.indices.contains(Int(index)) { asbd = formats[Int(index)].mASBD }
            }
        }

        guard asbd.mSampleRate > 0, asbd.mChannelsPerFrame > 0,
              let input = AVAudioFormat(streamDescription: &asbd),
              let native = AVAudioFormat(standardFormatWithSampleRate: asbd.mSampleRate, channels: asbd.mChannelsPerFrame),
              let converter = AVAudioConverter(from: input, to: native) else { throw RadioError.unsupported }
        if AudioFileStreamGetPropertyInfo(stream, kAudioFileStreamProperty_MagicCookieData, &size, nil) == noErr,
           size > 0, size <= 65_536 {
            var cookie = Data(count: Int(size))
            let read = cookie.withUnsafeMutableBytes { raw in
                AudioFileStreamGetProperty(stream, kAudioFileStreamProperty_MagicCookieData, &size, raw.baseAddress!)
            }
            if read == noErr { converter.magicCookie = cookie }
        }
        if native != output {
            guard let rate = AVAudioConverter(from: native, to: output) else { throw RadioError.unsupported }
            // Explicit mapping for mono stations sent to the stereo source node.
            if native.channelCount == 1 && output.channelCount == 2 { rate.channelMap = [0, 0] }
            rate.primeMethod = .none
            resampler = rate
        }
        decoder = converter
        return converter
    }

    private func receive(bytes: UInt32, packets: UInt32, data: UnsafeRawPointer,
                         details: UnsafeMutablePointer<AudioStreamPacketDescription>?) {
        guard failure == nil, let stream, packets > 0, bytes > 0 else { return }
        do {
            let converter = try decoder ?? configure(stream)
            let frameCapacity = converter.inputFormat.streamDescription.pointee.mFramesPerPacket
            let frames = max(4096, frameCapacity * 2)
            let maxPacket = details.map { d in (0..<Int(packets)).map { Int(d[$0].mDataByteSize) }.max() ?? 0 }
                ?? Int(bytes / packets)
            guard maxPacket > 0 else { throw RadioError.unsupported }
            let compressed = AVAudioCompressedBuffer(format: converter.inputFormat, packetCapacity: 1, maximumPacketSize: maxPacket)
            for i in 0..<Int(packets) {
                let info = details?[i] ?? AudioStreamPacketDescription(mStartOffset: Int64(i * maxPacket), mVariableFramesInPacket: 0, mDataByteSize: UInt32(maxPacket))
                guard info.mStartOffset >= 0, info.mStartOffset + Int64(info.mDataByteSize) <= Int64(bytes) else { throw RadioError.unsupported }
                compressed.data.copyMemory(from: data.advanced(by: Int(info.mStartOffset)), byteCount: Int(info.mDataByteSize))
                compressed.byteLength = info.mDataByteSize
                compressed.packetCount = 1
                compressed.packetDescriptions?.pointee = AudioStreamPacketDescription(mStartOffset: 0, mVariableFramesInPacket: info.mVariableFramesInPacket, mDataByteSize: info.mDataByteSize)
                guard let pcm = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: frames) else { throw RadioError.unsupported }
                try convert(converter, input: compressed, output: pcm)
                if pcm.frameLength > 0 { try append(pcm) }
            }
        } catch { failure = error }
    }

    private final class Once: @unchecked Sendable {
        var buffer: AVAudioBuffer?
        init(_ buffer: AVAudioBuffer) { self.buffer = buffer }
    }

    private func convert(_ converter: AVAudioConverter, input: AVAudioBuffer, output: AVAudioPCMBuffer) throws {
        let once = Once(input)
        var error: NSError?
        let status = converter.convert(to: output, error: &error) { _, status in
            let buffer = once.buffer
            once.buffer = nil
            status.pointee = buffer == nil ? .noDataNow : .haveData
            return buffer
        }
        if status == .error { throw error ?? RadioError.unsupported }
    }

    private func append(_ pcm: AVAudioPCMBuffer) throws {
        guard let resampler else { pending.append(pcm); return }
        let frames = AVAudioFrameCount(ceil(Double(pcm.frameLength) * output.sampleRate / pcm.format.sampleRate)) + 32
        guard let converted = AVAudioPCMBuffer(pcmFormat: output, frameCapacity: frames) else { throw RadioError.unsupported }
        try convert(resampler, input: pcm, output: converted)
        if converted.frameLength > 0 { pending.append(converted) }
    }
}
