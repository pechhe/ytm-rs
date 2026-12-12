// swiftc ios/YtmIOS/Sources/{AlbumListDTO,YTMAPI,WebMusicSolver}.swift ios/Tests/DownloadQualityProbe.swift -o /tmp/quality-scratch && /tmp/quality-scratch
import Foundation

@main
struct DownloadQualityProbe {
    static func main() async {
        let base = URL(string: "https://media.invalid/audio/master.m3u8")!
        let master = """
        #EXTM3U
        #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="233",NAME="Default",DEFAULT=YES,URI="low.m3u8"
        #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="234",NAME="Dub",URI="dub.m3u8"
        #EXT-X-MEDIA:URI="../standard.m3u8?sig=a,b",TYPE=AUDIO,GROUP-ID="234",DEFAULT=YES,NAME="English"
        #EXT-X-STREAM-INF:BANDWIDTH=5900000,CODECS="avc1.64001F,mp4a.40.2",AUDIO="233",RESOLUTION=1280x720
        video.m3u8
        """
        let hls = DownloadAudio.renditions(master, base: base)
        let direct: [String: Any] = ["adaptiveFormats": [
            ["mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 400000, "url": "https://media.invalid/webm"],
            ["mimeType": "video/mp4", "bitrate": 3000000, "url": "https://media.invalid/video"],
            ["mimeType": "audio/mp4", "itag": 139, "url": "https://media.invalid/low"],
            ["mimeType": "audio/mp4", "itag": 141, "signatureCipher": "s=encrypted"],
            ["mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "itag": 141, "url": "https://media.invalid/high"]
        ], "formats": [["mimeType": "audio/mpeg", "bitrate": 320000, "url": "https://media.invalid/highest"]]]
        var failures = [String]()
        func check(_ audio: DownloadAudio?, _ expected: String, _ name: String) {
            if audio?.url.absoluteString != "https://media.invalid/" + expected { failures.append(name) }
        }
        check(await DownloadAudio.select(direct, quality: .best, hls: hls), "highest", "best across both format lists and HLS")
        check(await DownloadAudio.select(direct, quality: .high, hls: hls), "high", "high target, not maximum")
        check(await DownloadAudio.select(direct, quality: .standard, hls: hls), "standard.m3u8?sig=a,b", "default HLS audio and relative URL")
        check(await DownloadAudio.select([:], quality: .saver, hls: hls), "audio/low.m3u8", "saver HLS")
        check(await DownloadAudio.select([:], quality: .best, hls: hls), "standard.m3u8?sig=a,b", "best HLS ignores video bandwidth")
        let variants = DownloadAudio.renditions("""
        #EXTM3U
        #EXT-X-STREAM-INF:BANDWIDTH=224000,AVERAGE-BANDWIDTH=96000,CODECS="mp4a.40.2"
        mid.m3u8
        #EXT-X-STREAM-INF:BANDWIDTH=192000,CODECS="mp4a.40.2"
        upper.m3u8
        """, base: base)
        check(await DownloadAudio.select([:], quality: .standard, hls: variants), "audio/mid.m3u8", "nearest available by average bitrate")
        check(await DownloadAudio.select([:], quality: .high, hls: variants), "audio/upper.m3u8", "high unavailable")
        let upload: [String: Any] = ["adaptiveFormats": [
            ["mimeType": "audio/mp4", "itag": 141, "signatureCipher": "s=missing-url"],
            ["mimeType": "audio/mp4", "itag": 140, "url": "https://media.invalid/upload"]
        ]]
        let player = WebMusicSolver.PlayerInfo(id: "fixture", sts: 0)
        check(await DownloadAudio.select(upload, quality: .best, hls: [], player: player), "upload", "signed-in upload fallback")
        if !failures.isEmpty { print(failures); exit(1) }
        print("DownloadQualityProbe: all checks passed")
    }
}
