// Standalone macOS probe of the iOS networking and Rust ring; see README.md.
import Foundation

@main
struct StreamProbe {
    static func main() async throws {
        let base = URL(string: CommandLine.arguments[1])!
        let ring = RadioRing()
        let segment = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[2]))
        var lastHLSSequence: UInt64?
        var retry = RadioStream.Retry()
        for attempt in 1...6 {
            let before = ring.seek(.max)
            do {
                try await RadioStream.run(url: base.appendingPathComponent("retry.m3u8"), into: ring, lastHLSSequence: &lastHLSSequence)
                preconditionFailure("Expected segment 102 to fail")
            } catch RadioError.badResponse(503) {
                let delay = retry.delay(after: RadioError.badResponse(503), previousChunk: before, ring: ring)
                precondition(retry.failures == attempt, "Duplicate audio reset the retry budget")
                precondition((delay == nil) == (attempt == 6), "Expected the stream to give up on failure 6")
            }
            var audio = Data()
            var sequence: UInt64 = 0
            while let block = ring.read(sequence) {
                audio.append(block.bytes)
                sequence += 1
            }
            precondition(audio == segment + segment, "Segments 100 and 101 must be buffered exactly once")
        }
        print("PASS: 503 retries preserved bytes and used the full retry budget")
    }
}
