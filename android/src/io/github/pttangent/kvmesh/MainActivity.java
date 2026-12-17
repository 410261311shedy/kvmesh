package io.github.pttangent.kvmesh;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Typeface;
import android.os.Bundle;
import android.provider.Settings;
import android.text.InputType;
import android.view.ViewGroup;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.NetworkInterface;
import java.util.Collections;

/** 設定畫面：名稱、配對碼、手動 IP、開啟無障礙服務 */
public class MainActivity extends Activity {
    private TextView state, ips;
    private Button enable;

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        float d = getResources().getDisplayMetrics().density;
        int pad = (int) (20 * d);

        LinearLayout col = new LinearLayout(this);
        col.setOrientation(LinearLayout.VERTICAL);
        col.setPadding(pad, pad, pad, pad);

        TextView title = new TextView(this);
        title.setText("KVMesh");
        title.setTextSize(26);
        title.setTypeface(Typeface.DEFAULT_BOLD);
        col.addView(title);
        TextView sub = new TextView(this);
        sub.setText("讓電腦上的 KVMesh 用鍵盤滑鼠控制這台手機。");
        col.addView(sub);

        state = new TextView(this);
        state.setTextSize(16);
        state.setPadding(0, pad, 0, pad / 2);
        col.addView(state);

        enable = new Button(this);
        enable.setOnClickListener(v -> startActivity(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)));
        col.addView(enable);

        EditText name = field(col, "本機名稱（電腦上的佈局格子會顯示這個名字）", Net.name(this), false);
        EditText pin = field(col, "區網配對碼（留空＝不驗證；Tailscale 一律免驗證）", Net.prefs(this).getString("pin", ""), true);
        EditText peers = field(col, "手動加入電腦的 IP（逗號分隔，可留空）", Net.prefs(this).getString("peers", ""), false);
        Button save = new Button(this);
        save.setText("儲存");
        save.setOnClickListener(v -> {
            Net.prefs(this).edit()
                    .putString("name", name.getText().toString().trim().replace(' ', '-'))
                    .putString("pin", pin.getText().toString())
                    .putString("peers", peers.getText().toString().trim())
                    .apply();
            state.setText("已儲存。名稱改了的話，請關閉再開啟無障礙服務。");
        });
        col.addView(save);

        ips = new TextView(this);
        ips.setPadding(0, pad, 0, 0);
        col.addView(ips);

        TextView help = new TextView(this);
        help.setPadding(0, pad, 0, 0);
        help.setText("操作方式\n"
                + "左鍵：點擊；按住移動：拖曳、滑動；按久一點：長按\n"
                + "右鍵或 Esc：返回\n"
                + "中鍵或單按 Win／Cmd：回主畫面\n"
                + "滾輪：上下捲動\n"
                + "鍵盤：在選中的輸入框直接打英數字；中文請在電腦上打好後複製，再在手機上 Ctrl+V 貼上\n\n"
                + "電腦端：在 KVMesh 的佈局格子把這台手機拖到要的位置，滑鼠移過邊緣就會切過來。");
        col.addView(help);

        ScrollView sv = new ScrollView(this);
        sv.addView(col);
        setContentView(sv);
    }

    private EditText field(LinearLayout col, String label, String value, boolean pin) {
        TextView l = new TextView(this);
        l.setText(label);
        l.setPadding(0, (int) (16 * getResources().getDisplayMetrics().density), 0, 0);
        col.addView(l);
        EditText e = new EditText(this);
        e.setText(value);
        e.setSingleLine(true);
        if (pin) e.setInputType(InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_VARIATION_PASSWORD);
        col.addView(e, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        return e;
    }

    @Override
    protected void onResume() {
        super.onResume();
        KvService.onStatus = this::refresh;
        refresh();
    }

    @Override
    protected void onPause() {
        KvService.onStatus = null;
        super.onPause();
    }

    private void refresh() {
        boolean on = KvService.instance != null;
        state.setText(on ? "狀態：" + KvService.status : "狀態：無障礙服務未開啟");
        state.setTextColor(on ? Color.rgb(80, 200, 120) : Color.rgb(240, 160, 60));
        enable.setText(on ? "無障礙設定（已開啟）" : "開啟無障礙服務：設定 → 已安裝的應用程式 → KVMesh");
        StringBuilder sb = new StringBuilder("這台的 IP：");
        try {
            for (NetworkInterface ni : Collections.list(NetworkInterface.getNetworkInterfaces())) {
                if (!ni.isUp() || ni.isLoopback()) continue;
                for (InetAddress a : Collections.list(ni.getInetAddresses())) {
                    if (a instanceof Inet4Address) sb.append("\n").append(a.getHostAddress()).append(Net.tailscale(a) ? "（Tailscale）" : "").append("  ").append(ni.getName());
                }
            }
        } catch (Exception ignored) {}
        ips.setText(sb.toString());
    }
}
