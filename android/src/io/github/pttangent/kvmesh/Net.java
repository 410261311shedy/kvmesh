package io.github.pttangent.kvmesh;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.wifi.WifiManager;
import android.os.Build;

import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.net.DatagramPacket;
import java.net.DatagramSocket;
import java.net.Inet4Address;
import java.net.Inet6Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;

import javax.crypto.Mac;
import javax.crypto.spec.SecretKeySpec;

/** KVMesh 被控端協定：與電腦版相同（TCP 24800 JSON 行、UDP 24800 快速通道、UDP 24801 自動發現） */
final class Net {
    static final int CTRL_PORT = 24800, DISC_PORT = 24801;
    static final String APP_ID = "kvmesh1";

    interface Sink {
        void pos(int x, int y);
        void rel(int dx, int dy);
        void button(int b, boolean down);
        void wheel(int dx, int dy);
        void key(int vk, boolean down);
        void clip(String text);
        void enter();
        void leave();
        int[] screenSize();
        void status(String s);
    }

    private final Context ctx;
    private final Sink sink;
    private volatile boolean running = true;
    private volatile long token = 0;
    private volatile InetAddress master = null;
    private volatile Socket current = null;
    private DatagramSocket disc, fast;
    private ServerSocket server;
    private WifiManager.MulticastLock lock;
    private final SecureRandom rnd = new SecureRandom();

    Net(Context ctx, Sink sink) { this.ctx = ctx; this.sink = sink; }

    static SharedPreferences prefs(Context c) { return c.getSharedPreferences("kvmesh", Context.MODE_PRIVATE); }
    static String name(Context c) {
        String n = prefs(c).getString("name", "");
        return n.isEmpty() ? (Build.MODEL == null ? "android" : Build.MODEL.replace(' ', '-')) : n;
    }

    void start() {
        try {
            WifiManager wm = (WifiManager) ctx.getApplicationContext().getSystemService(Context.WIFI_SERVICE);
            if (wm != null) { lock = wm.createMulticastLock("kvmesh"); lock.setReferenceCounted(false); lock.acquire(); }
        } catch (Exception ignored) {}
        new Thread(this::tcpLoop, "kv-tcp").start();
        new Thread(this::fastLoop, "kv-udp").start();
        new Thread(this::discLoop, "kv-disc").start();
        new Thread(this::announceLoop, "kv-announce").start();
        sink.status("等待主控連入（" + name(ctx) + "）");
    }

    void stop() {
        running = false;
        try { if (server != null) server.close(); } catch (Exception ignored) {}
        try { if (disc != null) disc.close(); } catch (Exception ignored) {}
        try { if (fast != null) fast.close(); } catch (Exception ignored) {}
        try { if (current != null) current.close(); } catch (Exception ignored) {}
        if (lock != null) try { lock.release(); } catch (Exception ignored) {}
    }

    // ---------- 自動發現 ----------
    private byte[] announce(boolean reply) throws Exception {
        JSONObject o = new JSONObject();
        o.put("app", APP_ID).put("name", name(ctx)).put("role", "client").put("os", "android").put("epoch", 0).put("reply", reply);
        return o.toString().getBytes(StandardCharsets.UTF_8);
    }

    private void announceLoop() {
        while (running) {
            try {
                if (disc != null) {
                    byte[] b = announce(false);
                    disc.send(new DatagramPacket(b, b.length, InetAddress.getByName("255.255.255.255"), DISC_PORT));
                    InetAddress m = master;
                    if (m != null) disc.send(new DatagramPacket(b, b.length, m, DISC_PORT));
                    for (String ip : prefs(ctx).getString("peers", "").split("[,\\s]+")) {
                        if (!ip.isEmpty()) disc.send(new DatagramPacket(b, b.length, InetAddress.getByName(ip), DISC_PORT));
                    }
                }
            } catch (Exception ignored) {}
            sleep(2000);
        }
    }

    private void discLoop() {
        try {
            disc = new DatagramSocket(null);
            disc.setReuseAddress(true);
            disc.setBroadcast(true);
            disc.bind(new InetSocketAddress(DISC_PORT));
            byte[] buf = new byte[2048];
            while (running) {
                DatagramPacket p = new DatagramPacket(buf, buf.length);
                disc.receive(p);
                try {
                    JSONObject a = new JSONObject(new String(p.getData(), 0, p.getLength(), StandardCharsets.UTF_8));
                    if (!APP_ID.equals(a.optString("app")) || name(ctx).equals(a.optString("name"))) continue;
                    // 收到公告就回覆自己的狀態，讓主控知道這台並連進來
                    if (!a.optBoolean("reply")) {
                        byte[] b = announce(true);
                        disc.send(new DatagramPacket(b, b.length, p.getAddress(), DISC_PORT));
                    }
                } catch (Exception ignored) {}
            }
        } catch (Exception e) {
            if (running) sink.status("自動發現埠 " + DISC_PORT + " 無法使用：" + e.getMessage());
        }
    }

    // ---------- 控制連線 ----------
    static boolean tailscale(InetAddress ip) {
        byte[] b = ip.getAddress();
        if (ip instanceof Inet4Address) return (b[0] & 0xff) == 100 && ((b[1] & 0xc0) == 64);
        if (ip instanceof Inet6Address) return (b[0] & 0xff) == 0xfd && (b[1] & 0xff) == 0x7a && (b[2] & 0xff) == 0x11 && (b[3] & 0xff) == 0x5c && (b[4] & 0xff) == 0xa1 && (b[5] & 0xff) == 0xe0;
        return false;
    }

    static String hmacHex(String key, String msg) throws Exception {
        Mac mac = Mac.getInstance("HmacSHA256");
        byte[] k = key.getBytes(StandardCharsets.UTF_8);
        mac.init(new SecretKeySpec(k.length == 0 ? new byte[1] : k, "HmacSHA256"));
        if (k.length == 0) { // 與電腦版一致：空金鑰
            mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(new byte[64], "HmacSHA256"));
        }
        StringBuilder sb = new StringBuilder();
        for (byte x : mac.doFinal(msg.getBytes(StandardCharsets.UTF_8))) sb.append(String.format("%02x", x));
        return sb.toString();
    }

    private String nonce() {
        byte[] b = new byte[32];
        rnd.nextBytes(b);
        StringBuilder sb = new StringBuilder();
        for (byte x : b) sb.append(String.format("%02x", x));
        return sb.toString();
    }

    private void tcpLoop() {
        try {
            server = new ServerSocket();
            server.setReuseAddress(true);
            server.bind(new InetSocketAddress(CTRL_PORT));
            while (running) {
                Socket s = server.accept();
                new Thread(() -> handle(s), "kv-conn").start();
            }
        } catch (Exception e) {
            if (running) sink.status("控制埠 " + CTRL_PORT + " 無法使用：" + e.getMessage());
        }
    }

    private static void send(OutputStream o, JSONObject m) throws Exception {
        synchronized (o) { o.write((m.toString() + "\n").getBytes(StandardCharsets.UTF_8)); o.flush(); }
    }

    private void handle(Socket s) {
        InetAddress ip = s.getInetAddress();
        try {
            s.setTcpNoDelay(true);
            BufferedReader r = new BufferedReader(new InputStreamReader(s.getInputStream(), StandardCharsets.UTF_8));
            OutputStream o = s.getOutputStream();
            String pin = prefs(ctx).getString("pin", "");
            boolean trusted = tailscale(ip) || pin.isEmpty();
            String challenge = trusted ? null : nonce();
            int[] wh = sink.screenSize();
            JSONObject hello = new JSONObject().put("t", "Hello").put("name", name(ctx)).put("os", "android").put("w", wh[0]).put("h", wh[1]);
            hello.put("challenge", challenge == null ? JSONObject.NULL : challenge);
            send(o, hello);
            if (challenge != null) {
                JSONObject a = new JSONObject(r.readLine());
                if (!"Auth".equals(a.optString("t")) || !hmacHex(pin, challenge).equals(a.optString("mac"))) {
                    send(o, new JSONObject().put("t", "Deny"));
                    sink.status("拒絕 " + ip.getHostAddress() + "：配對碼不符");
                    s.close();
                    return;
                }
            }
            send(o, new JSONObject().put("t", "Ok"));
            long tk = (rnd.nextLong() | 1L) & Long.MAX_VALUE;
            Socket old = current;
            current = s;
            token = tk;
            master = ip;
            if (old != null) try { old.close(); } catch (Exception ignored) {}
            send(o, new JSONObject().put("t", "Session").put("token", tk));
            sink.status("已連線：主控 " + ip.getHostAddress() + (trusted ? "（Tailscale／信任）" : "（已驗證配對碼）"));
            String line;
            while ((line = r.readLine()) != null) {
                JSONObject m;
                try { m = new JSONObject(line); } catch (Exception e) { continue; }
                switch (m.optString("t")) {
                    case "Pos": sink.pos(m.optInt("x"), m.optInt("y")); break;
                    case "Rel": sink.rel(m.optInt("dx"), m.optInt("dy")); break;
                    case "Btn": sink.button(m.optInt("b"), m.optBoolean("down")); break;
                    case "Wheel": sink.wheel(m.optInt("dx"), m.optInt("dy")); break;
                    case "Key": sink.key(m.optInt("vk"), m.optBoolean("down")); break;
                    case "Clip": sink.clip(m.optString("text")); break;
                    case "Enter": sink.enter(); break;
                    case "Leave": sink.leave(); break;
                    default: break; // Ping、Layout、GameMode 等不需處理
                }
            }
        } catch (Exception ignored) {
        } finally {
            if (current == s) {
                current = null;
                token = 0;
                sink.leave();
                sink.status("主控已斷線，等待重新連入（" + name(ctx) + "）");
            }
            try { s.close(); } catch (Exception ignored) {}
        }
    }

    // ---------- UDP 快速通道 ----------
    private void fastLoop() {
        try {
            fast = new DatagramSocket(null);
            fast.setReuseAddress(true);
            fast.bind(new InetSocketAddress(CTRL_PORT));
            byte[] buf = new byte[64];
            int[] ring = new int[32];
            java.util.Arrays.fill(ring, -1);
            int ri = 0;
            while (running) {
                DatagramPacket p = new DatagramPacket(buf, buf.length);
                fast.receive(p);
                int n = p.getLength();
                if (n < 16 || buf[0] != 'K' || buf[1] != 'M') continue;
                ByteBuffer bb = ByteBuffer.wrap(buf, 0, n).order(ByteOrder.LITTLE_ENDIAN);
                int type = buf[2];
                long tk = bb.getLong(4);
                int seq = bb.getInt(12);
                if (tk != token || token == 0 || !p.getAddress().equals(master)) continue;
                if (type == 3 || type == 5) { // 按鍵、點擊送三份：去重
                    boolean seen = false;
                    for (int v : ring) if (v == seq) { seen = true; break; }
                    if (seen) continue;
                    ring[ri] = seq; ri = (ri + 1) % 32;
                }
                switch (type) {
                    case 1: sink.rel(bb.getInt(16), bb.getInt(20)); break;
                    case 2: sink.pos(bb.getInt(16), bb.getInt(20)); break;
                    case 3: sink.button(buf[16] & 0xff, buf[17] != 0); break;
                    case 4: sink.wheel(bb.getInt(16), bb.getInt(20)); break;
                    case 5: sink.key(bb.getShort(16) & 0xffff, buf[18] != 0); break;
                    case 6: { // Ping → Pong
                        byte[] out = new byte[24];
                        System.arraycopy(buf, 0, out, 0, 24);
                        out[2] = 7;
                        fast.send(new DatagramPacket(out, 24, p.getAddress(), p.getPort()));
                        break;
                    }
                    default: break;
                }
            }
        } catch (Exception e) {
            if (running) sink.status("UDP " + CTRL_PORT + " 無法使用：" + e.getMessage());
        }
    }

    private static void sleep(long ms) { try { Thread.sleep(ms); } catch (InterruptedException ignored) {} }
}
