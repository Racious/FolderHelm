# 核對圖示：檔案內的資源，以及執行中視窗實際使用的大小圖示。
# 視窗在另外建立、不會顯示的桌面上以示範模式開啟，不連線、不寫入設定，也不影響目前的桌面。
#
#   .\packaging\windows\test-icon.ps1 -Path <EXE 或 Setup>[,…] [-Window <folderhelm.exe>] [-Capture <PNG>]
[CmdletBinding()]
param([string[]]$Path=@(),[string]$Window,[string]$Capture,[string]$Icon)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if(!$Path.Count -and !$Window){throw '沒有指定要核對的檔案或視窗'}
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;

public static class IconCheck {
    delegate bool NameCallback(IntPtr module, IntPtr type, IntPtr name, IntPtr data);
    delegate bool ScreenCallback(IntPtr monitor, IntPtr dc, ref Rect area, IntPtr data);
    delegate bool WindowCallback(IntPtr window, IntPtr data);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Startup { public int size; public string a, desktop, b; public int x, y, w, h, cx, cy, fill, flags; public short show, c; public IntPtr d, input, output, error; }
    [StructLayout(LayoutKind.Sequential)] struct Started { public IntPtr process, thread; public int id, threadId; }
    [StructLayout(LayoutKind.Sequential)] struct IconInfo { public bool icon; public int x, y; public IntPtr mask, color; }
    [StructLayout(LayoutKind.Sequential)] struct Header { public int size, width, height; public short planes, bits; public int compression, bytes, x, y, used, important; }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int left, top, right, bottom; }
    [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr LoadLibraryExW(string file, IntPtr reserved, uint flags);
    [DllImport("kernel32")] static extern bool FreeLibrary(IntPtr module);
    [DllImport("kernel32", SetLastError = true)] static extern bool EnumResourceNamesW(IntPtr module, IntPtr type, NameCallback callback, IntPtr data);
    [DllImport("kernel32")] static extern IntPtr FindResourceW(IntPtr module, IntPtr name, IntPtr type);
    [DllImport("kernel32")] static extern IntPtr LoadResource(IntPtr module, IntPtr resource);
    [DllImport("kernel32")] static extern IntPtr LockResource(IntPtr data);
    [DllImport("kernel32")] static extern int SizeofResource(IntPtr module, IntPtr resource);
    [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string file, StringBuilder command, IntPtr a, IntPtr b, bool inherit, uint flags, IntPtr environment, string folder, ref Startup startup, out Started started);
    [DllImport("kernel32")] static extern uint WaitForSingleObject(IntPtr handle, uint time);
    [DllImport("kernel32")] static extern bool TerminateProcess(IntPtr process, uint code);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("user32", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateDesktopW(string name, IntPtr a, IntPtr b, int flags, uint access, IntPtr c);
    [DllImport("user32")] static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("user32", SetLastError = true)] static extern bool SetThreadDesktop(IntPtr desktop);
    [DllImport("user32")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32")] static extern bool EnumDesktopWindows(IntPtr desktop, WindowCallback callback, IntPtr data);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr window, StringBuilder name, int length);
    [DllImport("user32")] static extern int GetWindowThreadProcessId(IntPtr window, out int process);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32")] static extern int GetDpiForWindow(IntPtr window);
    [DllImport("user32")] static extern int GetSystemMetricsForDpi(int metric, int dpi);
    [DllImport("user32", SetLastError = true)] static extern IntPtr SendMessageTimeoutW(IntPtr window, uint message, IntPtr a, IntPtr b, uint flags, uint time, out IntPtr result);
    [DllImport("user32")] static extern bool GetIconInfo(IntPtr icon, out IconInfo info);
    [DllImport("user32")] static extern IntPtr GetClassLongPtrW(IntPtr window, int index);
    [DllImport("user32")] static extern IntPtr GetDC(IntPtr window);
    [DllImport("user32")] static extern int ReleaseDC(IntPtr window, IntPtr dc);
    [DllImport("user32")] static extern bool EnumDisplayMonitors(IntPtr dc, IntPtr clip, ScreenCallback callback, IntPtr data);
    [DllImport("shcore")] static extern int GetDpiForMonitor(IntPtr monitor, int type, out int x, out int y);
    [DllImport("user32", SetLastError = true)] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32")] static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
    [DllImport("gdi32")] static extern int GetDIBits(IntPtr dc, IntPtr bitmap, int start, int lines, byte[] bits, ref Header header, uint usage);
    [DllImport("gdi32")] static extern bool DeleteObject(IntPtr value);

    static byte[] Resource(IntPtr module, IntPtr type, IntPtr name) {
        IntPtr found = FindResourceW(module, name, type);
        if (found == IntPtr.Zero) throw new Exception("missing resource " + type + "/" + name);
        byte[] data = new byte[SizeofResource(module, found)];
        Marshal.Copy(LockResource(LoadResource(module, found)), data, 0, data.Length);
        return data;
    }
    static string Hash(byte[] data) { using (SHA256 sha = SHA256.Create()) return BitConverter.ToString(sha.ComputeHash(data)).Replace("-", ""); }

    // ICO 檔：邊長 → 該幀內容
    public static SortedDictionary<int, byte[]> Source(string file) {
        byte[] data = File.ReadAllBytes(file);
        SortedDictionary<int, byte[]> frames = new SortedDictionary<int, byte[]>();
        for (int i = 0; i < BitConverter.ToUInt16(data, 4); i++) {
            int at = 6 + i * 16;
            byte[] frame = new byte[BitConverter.ToInt32(data, at + 8)];
            Buffer.BlockCopy(data, BitConverter.ToInt32(data, at + 12), frame, 0, frame.Length);
            frames.Add(data[at] == 0 ? 256 : data[at], frame);
        }
        return frames;
    }

    // 檔案內每一組圖示都必須與來源完全相同
    public static string File_(string file, string icon) {
        SortedDictionary<int, byte[]> source = Source(icon);
        IntPtr module = LoadLibraryExW(file, IntPtr.Zero, 0x22);
        if (module == IntPtr.Zero) throw new Win32Exception();
        try {
            List<string> groups = new List<string>();
            List<IntPtr> names = new List<IntPtr>();
            EnumResourceNamesW(module, (IntPtr)14, delegate(IntPtr m, IntPtr t, IntPtr n, IntPtr d) {
                if ((long)n >> 16 != 0) throw new Exception("named icon group");
                names.Add(n); return true;
            }, IntPtr.Zero);
            if (names.Count == 0) throw new Exception("no icon: " + file);
            foreach (IntPtr name in names) {
                byte[] group = Resource(module, (IntPtr)14, name);
                int count = BitConverter.ToUInt16(group, 4);
                if (count != source.Count) throw new Exception("group " + name + " has " + count + " sizes: " + file);
                HashSet<int> seen = new HashSet<int>();
                for (int i = 0; i < count; i++) {
                    int at = 6 + i * 14, side = group[at] == 0 ? 256 : group[at];
                    byte[] expected;
                    if (!seen.Add(side) || !source.TryGetValue(side, out expected) || Hash(Resource(module, (IntPtr)3, (IntPtr)BitConverter.ToUInt16(group, at + 12))) != Hash(expected))
                        throw new Exception("group " + name + " size " + side + " differs: " + file);
                }
                groups.Add(name + " (" + count + ")");
            }
            return "resource groups " + string.Join(", ", groups.ToArray()) + " match";
        } finally { FreeLibrary(module); }
    }

    static byte[] Pixels(IntPtr icon, out int side) {
        IconInfo info;
        if (!GetIconInfo(icon, out info)) throw new Exception("invalid icon handle");
        IntPtr dc = GetDC(IntPtr.Zero);
        try {
            Header header = new Header(); header.size = 40;
            if (GetDIBits(dc, info.color, 0, 0, null, ref header, 0) == 0) throw new Exception("icon size");
            side = header.width;
            if (Math.Abs(header.height) != side) throw new Exception("icon shape");
            header = new Header(); header.size = 40; header.width = side; header.height = -side; header.planes = 1; header.bits = 32;
            byte[] data = new byte[side * side * 4];
            if (GetDIBits(dc, info.color, 0, side, data, ref header, 0) != side) throw new Exception("icon pixels");
            return data;
        } finally { ReleaseDC(IntPtr.Zero, dc); DeleteObject(info.color); DeleteObject(info.mask); }
    }
    static byte[] Decode(byte[] png, int side) {
        using (Bitmap bitmap = new Bitmap(new MemoryStream(png))) {
            BitmapData bits = bitmap.LockBits(new Rectangle(0, 0, side, side), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            byte[] data = new byte[side * side * 4];
            Marshal.Copy(bits.Scan0, data, 0, data.Length);
            bitmap.UnlockBits(bits);
            return data;
        }
    }
    // 只比較看得見的像素；最大色差
    static int Difference(byte[] a, byte[] b) {
        int most = 0;
        for (int i = 0; i < a.Length; i += 4) {
            most = Math.Max(most, Math.Abs(a[i + 3] - b[i + 3]));
            if (a[i + 3] != 0 && b[i + 3] != 0) for (int c = 0; c < 3; c++) most = Math.Max(most, Math.Abs(a[i + c] - b[i + c]));
        }
        return most;
    }
    static IntPtr Ask(IntPtr window, int kind) {
        IntPtr result;
        if (SendMessageTimeoutW(window, 0x7f, (IntPtr)kind, IntPtr.Zero, 2, 5000, out result) == IntPtr.Zero) throw new Exception("window does not respond");
        return result;
    }

    static void Compare(IntPtr window, int dpi, SortedDictionary<int, byte[]> source, List<string> lines) {
        foreach (int kind in new int[] { 0, 1 }) {
            string label = kind == 0 ? "ICON_SMALL" : "ICON_BIG";
            int wanted = GetSystemMetricsForDpi(kind == 0 ? 49 : 11, dpi), side;
            IntPtr handle = Ask(window, kind);
            if (handle == IntPtr.Zero) throw new Exception(label + " is not set");
            byte[] actual = Pixels(handle, out side);
            if (side != wanted) throw new Exception(label + " is " + side + ", expected " + wanted);
            int difference = source.ContainsKey(side) ? Difference(actual, Decode(source[side], side)) : -1;
            if (difference > 1) throw new Exception(label + " differs by " + difference);
            lines.Add(label + " " + side + " max color difference " + difference);
        }
    }

    static string[] Inspect(IntPtr desktop, string program, string icon, string capture) {
        if (!SetThreadDesktop(desktop)) throw new Win32Exception();
        SetThreadDpiAwarenessContext((IntPtr)(-4));
        SortedDictionary<int, byte[]> source = Source(icon);
        List<string> lines = new List<string>();
        Startup startup = new Startup(); startup.size = Marshal.SizeOf(startup); startup.desktop = name;
        Started started;
        if (!CreateProcessW(program, new StringBuilder("\"" + program + "\" --demo-100k"), IntPtr.Zero, IntPtr.Zero, false, 0x08000000, IntPtr.Zero, Path.GetDirectoryName(program), ref startup, out started)) throw new Win32Exception();
        try {
            IntPtr window = IntPtr.Zero;
            for (int i = 0; i < 300 && window == IntPtr.Zero; i++) {
                if (WaitForSingleObject(started.process, 100) == 0) throw new Exception("program exited early");
                EnumDesktopWindows(desktop, delegate(IntPtr w, IntPtr d) {
                    int id; GetWindowThreadProcessId(w, out id); StringBuilder text = new StringBuilder(64); GetClassNameW(w, text, 64);
                    if (id == started.id && text.ToString() == "Zed::Window" && IsWindowVisible(w)) window = w;
                    return true;
                }, IntPtr.Zero);
            }
            if (window == IntPtr.Zero) throw new Exception("no window");
            for (int i = 0; i < 50 && Ask(window, 1) == IntPtr.Zero; i++) Thread.Sleep(100);
            Thread.Sleep(1500);
            int dpi = GetDpiForWindow(window);
            lines.Add("dpi " + dpi);
            foreach (int index in new int[] { -14, -34 }) {
                IntPtr handle = GetClassLongPtrW(window, index); int size = 0;
                byte[] actual = handle == IntPtr.Zero ? null : Pixels(handle, out size);
                lines.Add((index == -14 ? "class big " : "class small ") + (size == 0 ? "none" : size + " max color difference " + (source.ContainsKey(size) ? Difference(actual, Decode(source[size], size)) : -1)));
            }
            Compare(window, dpi, source, lines);
            if (capture != "") {
                Rect rect; GetWindowRect(window, out rect);
                using (Bitmap bitmap = new Bitmap(rect.right - rect.left, rect.bottom - rect.top)) {
                    using (Graphics graphics = Graphics.FromImage(bitmap)) {
                        IntPtr dc = graphics.GetHdc(); bool printed = PrintWindow(window, dc, 2); graphics.ReleaseHdc(dc);
                        lines.Add("capture " + printed);
                    }
                    bitmap.Save(capture, ImageFormat.Png);
                }
            }
            // 移到縮放比例不同的螢幕，再移回來；圖示都要跟著更換
            Dictionary<int, Rect> screens = new Dictionary<int, Rect>();
            EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, delegate(IntPtr m, IntPtr c, ref Rect area, IntPtr d) {
                int x, y; GetDpiForMonitor(m, 0, out x, out y); screens[x] = area; return true;
            }, IntPtr.Zero);
            if (screens.Count < 2) lines.Add("only one scale available; change of scale not tested");
            else foreach (int next in new List<int>(screens.Keys).FindAll(delegate(int d) { return d != dpi; }).ToArray()) {
                foreach (int target in new int[] { next, dpi }) {
                    Rect area = screens[target];
                    if (!SetWindowPos(window, IntPtr.Zero, area.left + 40, area.top + 40, 0, 0, 0x15)) throw new Win32Exception();
                    for (int i = 0; i < 50 && GetDpiForWindow(window) != target; i++) Thread.Sleep(100);
                    if (GetDpiForWindow(window) != target) throw new Exception("dpi did not change to " + target);
                    Thread.Sleep(1000);
                    lines.Add("moved to dpi " + target);
                    Compare(window, target, source, lines);
                }
            }
        } finally {
            TerminateProcess(started.process, 0); WaitForSingleObject(started.process, 5000);
            CloseHandle(started.thread); CloseHandle(started.process);
        }
        return lines.ToArray();
    }
    static string name;
    public static string[] Live(string program, string icon, string capture) {
        name = "FolderHelmIcon" + Guid.NewGuid().ToString("N");
        IntPtr desktop = CreateDesktopW(name, IntPtr.Zero, IntPtr.Zero, 0, 0x10000000, IntPtr.Zero);
        if (desktop == IntPtr.Zero) throw new Win32Exception();
        string[] lines = null; Exception error = null;
        Thread thread = new Thread(delegate() { try { lines = Inspect(desktop, program, icon, capture); } catch (Exception e) { error = e; } });
        thread.Start(); thread.Join(); CloseDesktop(desktop);
        if (error != null) throw new Exception(error.Message, error);
        return lines;
    }
}
'@
if(!$Icon){$Icon=Join-Path $PSScriptRoot "..\..\assets\icon\FolderHelm.ico"}
$source=(Resolve-Path -LiteralPath $Icon).Path
foreach($file in $Path){
    $full=(Resolve-Path -LiteralPath $file).Path
    Write-Host "$full $([IconCheck]::File_($full,$source))"
}
if($Window){
    $image=if($Capture){$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Capture)}else{''}
    foreach($line in [IconCheck]::Live((Resolve-Path -LiteralPath $Window).Path,$source,$image)){Write-Host "window $line"}
}
Write-Host 'Icon check passed'
