package io.github.pttangent.kvmesh;

/** Windows 虛擬鍵碼 → 字元（美式鍵盤） */
final class Keys {
    private Keys() {}

    static String toChar(int vk, boolean shift, boolean caps) {
        if (vk >= 0x41 && vk <= 0x5A) {
            char c = (char) ('a' + (vk - 0x41));
            return String.valueOf((shift ^ caps) ? Character.toUpperCase(c) : c);
        }
        if (vk >= 0x30 && vk <= 0x39) return String.valueOf((shift ? ")!@#$%^&*(" : "0123456789").charAt(vk - 0x30));
        if (vk >= 0x60 && vk <= 0x69) return String.valueOf((char) ('0' + (vk - 0x60)));
        switch (vk) {
            case 0x20: return " ";
            case 0x09: return "\t";
            case 0x6A: return "*";
            case 0x6B: return "+";
            case 0x6D: return "-";
            case 0x6E: return ".";
            case 0x6F: return "/";
            case 0xBA: return shift ? ":" : ";";
            case 0xBB: return shift ? "+" : "=";
            case 0xBC: return shift ? "<" : ",";
            case 0xBD: return shift ? "_" : "-";
            case 0xBE: return shift ? ">" : ".";
            case 0xBF: return shift ? "?" : "/";
            case 0xC0: return shift ? "~" : "`";
            case 0xDB: return shift ? "{" : "[";
            case 0xDC: return shift ? "|" : "\\";
            case 0xDD: return shift ? "}" : "]";
            case 0xDE: return shift ? "\"" : "'";
            default: return null;
        }
    }
}
