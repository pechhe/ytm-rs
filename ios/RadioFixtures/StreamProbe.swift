// Standalone macOS probe of the iOS networking and Rust ring; see README.md.
import AVFoundation

@main
struct StreamProbe {
    static func main() async throws {
        let base = URL(string: CommandLine.arguments[1])!
        let ring = RadioRing()
        let segment = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2]))
        var hlsCursor: RadioStream.HLSCursor?
        var retry = RadioStream.Retry()
        for attempt in 1...6 {
            let before = ring.seek(.max)
            do {
                try await RadioStream.run(url: base.appendingPathComponent("retry.m3u8"), into: ring, hlsCursor: &hlsCursor)
                preconditionFailure("Expected segment 102 to fail")
            } catch RadioError.badResponse(503) {
                let delay = retry.delay(after: RadioError.badResponse(503), previousChunk: before, ring: ring)
                precondition(retry.failures == attempt, "Duplicate audio reset the retry budget")
                precondition((delay == nil) == (attempt == 6), "Expected the stream to give up on failure 6")
            }
            precondition(bufferedAudio(ring) == segment + segment, "Segments 100 and 101 must be buffered exactly once")
        }
        print("PASS: 503 retries preserved bytes and used the full retry budget")

        do {
            let ring = RadioRing()
            let replacement = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[3]))
            let master = base.appendingPathComponent("switch.m3u8")
            var hlsCursor: RadioStream.HLSCursor?
            do {
                try await RadioStream.run(url: master, into: ring, hlsCursor: &hlsCursor)
                preconditionFailure("Expected the first variant to fail on segment 102")
            } catch RadioError.badResponse(503) {
                precondition(bufferedAudio(ring) == segment + segment, "Expected segments 100 and 101 from the first variant")
            }
            try await RadioStream.run(url: master, into: ring, hlsCursor: &hlsCursor)
            precondition(bufferedAudio(ring) == segment + segment + replacement + replacement + replacement,
                         "Expected segments 10–12 from the replacement variant at its live edge")
            try checkVariantPlayback(ring, firstVariantBytes: 2 * segment.count)
        }
        print("PASS: reconnect buffered and decoded the replacement variant from its live edge")

        do {
            let ring = RadioRing()
            var hlsCursor: RadioStream.HLSCursor?
            try await RadioStream.run(url: base.appendingPathComponent("rotating.m3u8"), into: ring, hlsCursor: &hlsCursor)
            precondition(bufferedAudio(ring) == segment + segment + segment,
                         "Segments 100–102 must be buffered exactly once when the redirect token changes")
            var sequence: UInt64 = 0
            var previousLine: Int64?
            while let block = ring.read(sequence) {
                precondition(!block.needsDecoderReset(expecting: sequence, after: previousLine),
                             "A refreshed redirect must not reset the decoder")
                previousLine = block.line
                sequence += 1
            }
        }
        print("PASS: rotating redirects did not replay audio or reset the decoder")

        for path in ["large-playlist.m3u8", "declared-playlist.m3u8", "large-segment.m3u8", "declared-segment.m3u8"] {
            let ring = RadioRing()
            var hlsCursor: RadioStream.HLSCursor?
            do {
                try await RadioStream.run(url: base.appendingPathComponent(path), into: ring, hlsCursor: &hlsCursor)
                preconditionFailure("Expected an oversized response to be rejected: \(path)")
            } catch RadioError.unsupported {
                precondition(ring.span() == nil && hlsCursor == nil, "Oversized response made it into the ring")
            } catch {
                preconditionFailure("Expected a size rejection rather than a network error for \(path): \(error)")
            }
        }
        print("PASS: HLS responses over the cap were rejected before appending")
    }

    private static func checkVariantPlayback(_ ring: RadioRing, firstVariantBytes: Int) throws {
        let output = AVAudioFormat(standardFormatWithSampleRate: 48_000, channels: 2)!
        var decoder: RadioDecoder?
        var sequence: UInt64 = 0
        var bytes = 0
        var replacementFrames = 0
        var previousLine: Int64?
        while let block = ring.read(sequence) {
            let atSwitch = bytes == firstVariantBytes
            precondition(block.startsVariant == atSwitch, "Expected one decoder boundary at the variant switch")
            if block.needsDecoderReset(expecting: sequence, after: previousLine) {
                precondition(decoder?.sourceFormat?.mFormatID == kAudioFormatMPEG4AAC, "Expected AAC-LC before the switch")
                decoder = nil
            }
            if decoder == nil { decoder = try RadioDecoder(codec: block.codec, output: output) }
            let pcm = try decoder?.feed(block.bytes) ?? []
            if bytes >= firstVariantBytes {
                replacementFrames += pcm.reduce(0) { $0 + Int($1.frameLength) }
            }
            bytes += block.bytes.count
            previousLine = block.line
            sequence += 1
        }
        precondition([kAudioFormatMPEG4AAC_HE, kAudioFormatMPEG4AAC_HE_V2].contains(decoder?.sourceFormat?.mFormatID ?? 0),
                     "The replacement variant must decode as HE-AAC, not reuse AAC-LC configuration")
        precondition((540_000...610_000).contains(replacementFrames), "Expected about 12 seconds of replacement PCM, got \(replacementFrames) frames")
    }

    private static func bufferedAudio(_ ring: RadioRing) -> Data {
        var audio = Data()
        var sequence: UInt64 = 0
        while let block = ring.read(sequence) {
            audio.append(block.bytes)
            sequence += 1
        }
        return audio
    }
}
