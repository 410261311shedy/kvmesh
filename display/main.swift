// kvmesh-display：在 Mac 上建一個虛擬螢幕，擷取畫面、硬體編碼成 H.264，用 UDP 送給被控端顯示。
// 由 KVMesh 啟動；標準輸入關閉（KVMesh 結束）時自動結束並移除虛擬螢幕。
//
// 封包（小端序，20 位元組標頭）：
//   "KV" | 類型 u8 | 旗標 u8 | 畫格 u32 | 片段 u16 | 片段數 u16 | 時間 u64(µs) | 內容
//   類型 1 影像片段（旗標 1＝關鍵畫格）  2 被控端已顯示（回傳畫格與時間）
//        3 被控端要求關鍵畫格            4 Ping（主控送）  5 Pong（被控端回）
import Foundation
import CoreGraphics
import CoreMedia
import CoreVideo
import ScreenCaptureKit
import VideoToolbox

setvbuf(stdout, nil, _IOLBF, 0)

// ---------- 參數 ----------
var opts: [String: String] = [:]
do {
    var it = CommandLine.arguments.dropFirst().makeIterator()
    while let k = it.next() { if k.hasPrefix("--"), let v = it.next() { opts[String(k.dropFirst(2))] = v } }
}
guard let target = opts["to"] else { print("ERR 需要 --to IP"); exit(2) }
let port = UInt16(opts["port"] ?? "24804")!
let W = Int(opts["w"] ?? "1920")!, H = Int(opts["h"] ?? "1080")!
let FPS = Int(opts["fps"] ?? "60")!
let idleNs = UInt64(Int(opts["idle"] ?? "200")!) * 1_000_000
let side = opts["side"] ?? "right"
// 碼率會依網路自動調整：從 start 開始，在 min～max 之間
let maxRate = Double(opts["mbps"] ?? "20")! * 1e6
let minRate = 1.5e6
var curRate = Double(opts["start"] ?? "6")! * 1e6
// 編碼解析度上限（像素數）：走網路時降解析度換流暢；虛擬螢幕本身仍是對方螢幕的原生解析度
let maxPx = Double(opts["maxpx"] ?? "1440000")!
let scale = min(1.0, (maxPx / Double(W * H)).squareRoot())
let EW = Int(Double(W) * scale) & ~1, EH = Int(Double(H) * scale) & ~1

func nowUs() -> UInt64 { UInt64(DispatchTime.now().uptimeNanoseconds / 1000) }

// ---------- UDP ----------
let sock = socket(AF_INET, SOCK_DGRAM, 0)
var sndbuf: Int32 = 8 << 20
setsockopt(sock, SOL_SOCKET, SO_SNDBUF, &sndbuf, socklen_t(MemoryLayout<Int32>.size))
var dest = sockaddr_in()
dest.sin_family = sa_family_t(AF_INET)
dest.sin_port = port.bigEndian
guard inet_pton(AF_INET, target, &dest.sin_addr) == 1 else { print("ERR IP 格式不對：\(target)"); exit(2) }

func sendPacket(_ type: UInt8, flags: UInt8 = 0, frame: UInt32 = 0, idx: UInt16 = 0, cnt: UInt16 = 0, ts: UInt64 = 0, body: UnsafeRawBufferPointer? = nil) {
    var p = [UInt8](repeating: 0, count: 20 + (body?.count ?? 0))
    p[0] = 0x4B; p[1] = 0x56; p[2] = type; p[3] = flags
    withUnsafeBytes(of: frame.littleEndian) { p.replaceSubrange(4..<8, with: $0) }
    withUnsafeBytes(of: idx.littleEndian) { p.replaceSubrange(8..<10, with: $0) }
    withUnsafeBytes(of: cnt.littleEndian) { p.replaceSubrange(10..<12, with: $0) }
    withUnsafeBytes(of: ts.littleEndian) { p.replaceSubrange(12..<20, with: $0) }
    if let b = body, b.count > 0 { p.withUnsafeMutableBytes { dst in UnsafeMutableRawBufferPointer(rebasing: dst[20...]).copyMemory(from: b) } }
    _ = p.withUnsafeBytes { buf in
        withUnsafePointer(to: &dest) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { sendto(sock, buf.baseAddress, buf.count, 0, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) } }
    }
}

// ---------- 統計 ----------
let statLock = NSLock()
var frames = 0, bytes = 0, e2eSum = 0.0, e2eN = 0, rtt = 0.0
var needKey = true
var losses = 0, calm = 0, baseE2E = 1e9

// 收被控端回報
Thread {
    var buf = [UInt8](repeating: 0, count: 64)
    while true {
        let n = recv(sock, &buf, buf.count, 0)
        if n < 20 || buf[0] != 0x4B || buf[1] != 0x56 { continue }
        let ts = buf[12..<20].withUnsafeBytes { $0.loadUnaligned(as: UInt64.self) }.littleEndian
        let now = nowUs()
        statLock.lock()
        switch buf[2] {
        case 2: e2eSum += Double(now &- ts) / 1000; e2eN += 1   // 擷取 → 對方顯示 → 回報
        case 3: needKey = true; losses += 1
        case 5: rtt = Double(now &- ts) / 1000
        default: break
        }
        statLock.unlock()
    }
}.start()

// Ping 與每秒統計
Thread {
    while true {
        sendPacket(4, ts: nowUs())
        Thread.sleep(forTimeInterval: 1)
        statLock.lock()
        // 回報時間包含回程，減掉半個來回才是「擷取到顯示」
        let e2e = e2eN > 0 ? e2eSum / Double(e2eN) - rtt / 2 : -1
        // 自動調整碼率：掉包或延遲明顯變大 → 降 30%；連續 3 秒穩定 → 升 10%
        if e2e > 0 { baseE2E = min(baseE2E * 1.01 + 0.5, max(e2e, 1)) }
        let congested = losses > 0 || (e2e > 0 && e2e > baseE2E + 60)
        if congested { curRate = max(minRate, curRate * 0.7); calm = 0 }
        else { calm += 1; if calm >= 3 { curRate = min(maxRate, curRate * 1.1); calm = 0 } }
        let line = String(format: "STAT fps=%d mbps=%.1f target=%.1f latency=%.0f rtt=%.0f loss=%d res=%dx%d", frames, Double(bytes) * 8 / 1e6, curRate / 1e6, e2e, rtt, losses, EW, EH)
        let r = curRate
        frames = 0; bytes = 0; e2eSum = 0; e2eN = 0; losses = 0
        statLock.unlock()
        // 一定要在放開鎖之後才動編碼器：編碼器送出畫面時也要拿這把鎖，否則會互相卡死
        setRate(r)
        print(line)
    }
}.start()

// 父行程（KVMesh）結束 → 標準輸入 EOF → 結束
Thread {
    while readLine() != nil {}
    print("BYE stdin closed")
    exit(0)
}.start()

// ---------- 虛擬螢幕 ----------
let desc = CGVirtualDisplayDescriptor()
desc.queue = DispatchQueue.main
desc.name = "KVMesh 延伸螢幕"
desc.maxPixelsWide = UInt32(W)
desc.maxPixelsHigh = UInt32(H)
desc.sizeInMillimeters = CGSize(width: Double(W) / 96 * 25.4, height: Double(H) / 96 * 25.4)
desc.productID = 0x4B56
desc.vendorID = 0x4B4D
desc.serialNum = UInt32(getpid())
guard let vd = CGVirtualDisplay(descriptor: desc) else { print("ERR 無法建立虛擬螢幕"); exit(1) }
let settings = CGVirtualDisplaySettings()
settings.hiDPI = 0
settings.modes = [CGVirtualDisplayMode(width: UInt32(W), height: UInt32(H), refreshRate: 60)]
guard vd.apply(settings) else { print("ERR 無法設定虛擬螢幕解析度"); exit(1) }
let displayID = CGDirectDisplayID(vd.displayID)
print("DISPLAY id=\(displayID) \(W)x\(H)@\(FPS) encode=\(EW)x\(EH)")

// 依佈局放到主螢幕旁邊
func place() {
    let main = CGDisplayBounds(CGMainDisplayID())
    var x = Int32(main.maxX), y = Int32(main.minY)
    switch side {
    case "left": x = Int32(main.minX) - Int32(W)
    case "top": x = Int32(main.minX); y = Int32(main.minY) - Int32(H)
    case "bottom": x = Int32(main.minX); y = Int32(main.maxY)
    default: break
    }
    var cfg: CGDisplayConfigRef?
    CGBeginDisplayConfiguration(&cfg)
    // macOS 有時會自動把新螢幕設成鏡像：強制改成延伸
    CGConfigureDisplayMirrorOfDisplay(cfg, displayID, kCGNullDirectDisplay)
    CGConfigureDisplayOrigin(cfg, displayID, x, y)
    CGCompleteDisplayConfiguration(cfg, .forSession)
    print("PLACED mirror=\(CGDisplayMirrorsDisplay(displayID)) origin=\(CGDisplayBounds(displayID).origin)")
}
// 確認幾次（系統可能在建好後才套用鏡像）
for t in [1.5, 3.0] { DispatchQueue.main.asyncAfter(deadline: .now() + t) { if CGDisplayMirrorsDisplay(displayID) != kCGNullDirectDisplay || CGDisplayIsInMirrorSet(displayID) != 0 { place() } } }
DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { place() }

// ---------- 編碼 ----------
func setRate(_ r: Double) {
    guard let e = gEncRate else { return }
    VTSessionSetProperty(e, key: kVTCompressionPropertyKey_AverageBitRate, value: Int(r) as CFNumber)
    // 硬上限：每秒最多 1.5 倍平均碼率，避免爆量塞爆上傳
    VTSessionSetProperty(e, key: kVTCompressionPropertyKey_DataRateLimits, value: [Int(r * 1.5 / 8), 1] as CFArray)
}
nonisolated(unsafe) var gEncRate: VTCompressionSession?
// 平滑送出：把一張畫面的封包分散送，不要一次全部衝出去（網路上會被丟）
let sendQ = DispatchQueue(label: "send", qos: .userInteractive)
var session: VTCompressionSession?
var frameNo: UInt32 = 0
let maxChunk = 1180

func sendFrame(_ data: [UInt8], key: Bool, ts: UInt64) {
    frameNo &+= 1
    let fno = frameNo
    let cnt = (data.count + maxChunk - 1) / maxChunk
    statLock.lock(); let rate = curRate; statLock.unlock()
    // 以 3 倍目標碼率的速度送：一般畫格幾毫秒送完，大的關鍵畫格不會瞬間塞爆
    let pace = Double(maxChunk * 8) / (rate * 3)
    sendQ.async {
        let t0 = DispatchTime.now().uptimeNanoseconds
        data.withUnsafeBytes { all in
            for i in 0..<cnt {
                let s = i * maxChunk, e = min(data.count, s + maxChunk)
                sendPacket(1, flags: key ? 1 : 0, frame: fno, idx: UInt16(i), cnt: UInt16(cnt), ts: ts, body: UnsafeRawBufferPointer(rebasing: all[s..<e]))
                let due = t0 + UInt64(Double(i + 1) * pace * 1e9)
                let now = DispatchTime.now().uptimeNanoseconds
                if due > now + 200_000 { usleep(UInt32((due - now) / 1000)) }
            }
        }
    }
    statLock.lock(); frames += 1; bytes += data.count; statLock.unlock()
}

let encodeDone: VTCompressionOutputCallback = { _, src, status, _, sb in
    guard status == noErr, let sb = sb, let block = CMSampleBufferGetDataBuffer(sb) else { return }
    let ts = UInt64(UInt(bitPattern: src))
    var key = true
    if let att = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[CFString: Any]], let a = att.first {
        key = !(a[kCMSampleAttachmentKey_NotSync] as? Bool ?? false)
    }
    var out: [UInt8] = []
    let startCode: [UInt8] = [0, 0, 0, 1]
    if key, let fmt = CMSampleBufferGetFormatDescription(sb) {
        var count = 0
        CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil, parameterSetCountOut: &count, nalUnitHeaderLengthOut: nil)
        for i in 0..<count {
            var p: UnsafePointer<UInt8>?; var n = 0
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, parameterSetIndex: i, parameterSetPointerOut: &p, parameterSetSizeOut: &n, parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil)
            if let p = p { out += startCode; out += UnsafeBufferPointer(start: p, count: n) }
        }
    }
    // AVCC（4 位元組長度）→ Annex B（起始碼）
    var len = 0; var ptr: UnsafeMutablePointer<Int8>?
    CMBlockBufferGetDataPointer(block, atOffset: 0, lengthAtOffsetOut: nil, totalLengthOut: &len, dataPointerOut: &ptr)
    guard let base = ptr else { return }
    let raw = UnsafeRawPointer(base)
    var off = 0
    while off + 4 <= len {
        let n = Int(UInt32(bigEndian: raw.loadUnaligned(fromByteOffset: off, as: UInt32.self)))
        off += 4
        if n <= 0 || off + n > len { break }
        out += startCode
        out += UnsafeRawBufferPointer(start: raw + off, count: n)
        off += n
    }
    sendFrame(out, key: key, ts: ts)
}

let spec = [kVTVideoEncoderSpecification_EnableLowLatencyRateControl: true,
            kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: true] as CFDictionary
var st = VTCompressionSessionCreate(allocator: nil, width: Int32(EW), height: Int32(EH), codecType: kCMVideoCodecType_H264,
                                    encoderSpecification: spec, imageBufferAttributes: nil, compressedDataAllocator: nil,
                                    outputCallback: encodeDone, refcon: nil, compressionSessionOut: &session)
if st != noErr {
    // 低延遲碼率控制不支援時退回一般硬體編碼
    st = VTCompressionSessionCreate(allocator: nil, width: Int32(EW), height: Int32(EH), codecType: kCMVideoCodecType_H264,
                                    encoderSpecification: nil, imageBufferAttributes: nil, compressedDataAllocator: nil,
                                    outputCallback: encodeDone, refcon: nil, compressionSessionOut: &session)
}
guard st == noErr, session != nil else { print("ERR 無法建立硬體編碼器 \(st)"); exit(1) }
let enc = session!
gEncRate = enc
nonisolated(unsafe) var gEnc: VTCompressionSession? = enc
VTSessionSetProperty(enc, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
VTSessionSetProperty(enc, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
VTSessionSetProperty(enc, key: kVTCompressionPropertyKey_ProfileLevel, value: kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel)
VTSessionSetProperty(enc, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: (FPS * 10) as CFNumber)
VTSessionSetProperty(enc, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: FPS as CFNumber)
setRate(curRate)
VTCompressionSessionPrepareToEncodeFrames(enc)

// ---------- 擷取 ----------
final class Out: NSObject, SCStreamOutput, SCStreamDelegate {
    var lastPB: CVPixelBuffer?
    func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen else { return }
        // 只編碼有新內容的畫格（畫面沒變時不送）
        guard let att = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let raw = att.first?[.status] as? Int, let status = SCFrameStatus(rawValue: raw) else { return }
        var pb = CMSampleBufferGetImageBuffer(sb)
        if status != .complete {
            // 要求關鍵畫格時，就算畫面沒變也重送上一張
            statLock.lock(); let k = needKey; statLock.unlock()
            if !(k && lastPB != nil) { return }
            pb = lastPB
        }
        guard let img = pb else { return }
        lastPB = img
        encode(img)
    }
    func encode(_ img: CVPixelBuffer) {
        lastEncode = DispatchTime.now().uptimeNanoseconds
        statLock.lock(); let k = needKey; needKey = false; statLock.unlock()
        let props = k ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        let ts = nowUs()
        VTCompressionSessionEncodeFrame(gEnc!, imageBuffer: img, presentationTimeStamp: CMTime(value: CMTimeValue(ts), timescale: 1_000_000),
                                        duration: .invalid, frameProperties: props, sourceFrameRefcon: UnsafeMutableRawPointer(bitPattern: UInt(ts)), infoFlagsOut: nil)
    }
    func stream(_ s: SCStream, didStopWithError e: Error) { print("ERR 擷取停止：\(e.localizedDescription)"); exit(1) }
}
let out = Out()
var stream: SCStream?

func startCapture(_ tries: Int) {
    SCShareableContent.getWithCompletionHandler { content, err in
        guard let content = content else {
            print("ERR 需要「螢幕錄製」權限：\(err?.localizedDescription ?? "")")
            exit(3)
        }
        guard let d = content.displays.first(where: { $0.displayID == displayID }) else {
            if tries > 0 { DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { startCapture(tries - 1) } } else { print("ERR 找不到虛擬螢幕"); exit(1) }
            return
        }
        let cfg = SCStreamConfiguration()
        cfg.width = EW; cfg.height = EH
        cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(FPS))
        cfg.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        cfg.queueDepth = 3
        cfg.showsCursor = true
        let s = SCStream(filter: SCContentFilter(display: d, excludingWindows: []), configuration: cfg, delegate: out)
        do {
            try s.addStreamOutput(out, type: .screen, sampleHandlerQueue: DispatchQueue(label: "cap", qos: .userInteractive))
        } catch { print("ERR \(error)"); exit(1) }
        s.startCapture { e in
            if let e = e { print("ERR 無法開始擷取：\(e.localizedDescription)"); exit(3) }
            print("READY")
        }
        stream = s
    }
}
DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { startCapture(10) }

// 關鍵畫格要求沒有新畫面時也要送：定時檢查
// 畫面靜止時每 200ms 重送最後一張（5 fps），串流不會斷、掉包後也能很快補回；要關鍵畫格時立刻送
nonisolated(unsafe) var lastEncode = DispatchTime.now().uptimeNanoseconds
let refreshQ = DispatchQueue(label: "refresh", qos: .userInteractive)
Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in
    statLock.lock(); let k = needKey; statLock.unlock()
    let idle = DispatchTime.now().uptimeNanoseconds - lastEncode > idleNs
    if (k || idle), let pb = out.lastPB { refreshQ.async { out.encode(pb) } }
}

nonisolated(unsafe) let keepDisplay = vd
_ = keepDisplay
// 主執行緒永遠不返回（RunLoop.run() 在某些情況會提早返回，導致整個程式結束）
while true { RunLoop.main.run(mode: .default, before: .distantFuture) }
