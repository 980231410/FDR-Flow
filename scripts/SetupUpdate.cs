using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

// Installer-only helper. Target the mixer window before releasing the device host.
internal static class SetupUpdate
{
    delegate bool EnumCallback(IntPtr window, IntPtr data);
    [DllImport("user32.dll")]
    static extern bool EnumWindows(EnumCallback callback, IntPtr data);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetWindowText(IntPtr window, StringBuilder text, int length);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetClassName(IntPtr window, StringBuilder name, int length);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern uint RegisterWindowMessage(string name);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr SendMessageTimeout(IntPtr window, uint message, IntPtr wParam, IntPtr lParam,
                                            uint flags, uint timeout, out IntPtr result);

    static bool Installed(string folder)
    {
        // A per-user uninstall entry may have gone missing. Require the original
        // Inno x64 log and matching uninstaller even when the registry is intact.
        foreach (string log in Directory.GetFiles(folder, "unins???.dat"))
        {
            string tool = Path.ChangeExtension(log, ".exe");
            if (!File.Exists(tool) || (File.GetAttributes(log) & FileAttributes.ReparsePoint) != 0) continue;
            byte[] header = new byte[192];
            using (var stream = File.OpenRead(log))
                if (stream.Read(header, 0, header.Length) != header.Length) continue;
            if (Encoding.ASCII.GetString(header, 0, 64).StartsWith("Inno Setup Uninstall Log", StringComparison.Ordinal)
                && Encoding.ASCII.GetString(header, 64, 128).TrimEnd('\0', ' ') == "FDRFlow.Windows.x64"
                && FileVersionInfo.GetVersionInfo(tool).ProductName.Trim() == "FDR Flow") return true;
        }
        return false;
    }

    static int CloseMixer(Process process)
    {
        IntPtr window = IntPtr.Zero;
        var text = new StringBuilder(256);
        for (int i = 0; i < 50 && window == IntPtr.Zero; ++i)
        {
            if (process.HasExited) return 0;
            EnumWindows(delegate(IntPtr h, IntPtr data) {
                uint pid;
                GetWindowThreadProcessId(h, out pid);
                if (pid != process.Id || GetWindowText(h, text, text.Capacity) == 0 || text.ToString() != "FDR Flow · 音频引擎") return true;
                if (GetClassName(h, text, text.Capacity) == 0 || !text.ToString().StartsWith("WindowsForms10.Window.", StringComparison.Ordinal)) return true;
                window = h;
                return false;
            }, IntPtr.Zero);
            if (window == IntPtr.Zero) System.Threading.Thread.Sleep(100);
        }
        uint owner;
        if (process.HasExited) return 0;
        if (window == IntPtr.Zero || GetWindowThreadProcessId(window, out owner) == 0 || owner != process.Id) return 10003;

        // Legacy WinForms builds hide on WM_CLOSE. Request an update close on
        // the actual form (including hidden tray windows) so FormClosing runs.
        const uint QueryEndSession = 0x11, EndSession = 0x16, Block = 1;
        IntPtr answer, closeApp = new IntPtr(1); // ENDSESSION_CLOSEAPP
        uint request = RegisterWindowMessage("FDRFlow.Windows.x64.CloseForUpdate");
        if (request == 0 || SendMessageTimeout(window, request, IntPtr.Zero, IntPtr.Zero, Block, 5000, out answer) == IntPtr.Zero)
            return 10004;
        if (answer == new IntPtr(1))
        {
            if (!process.WaitForExit(30000)) return 1460;
            return process.ExitCode == 0 ? 0 : 10005;
        }
        if (process.HasExited) return 0;
        if (GetWindowThreadProcessId(window, out owner) == 0 || owner != process.Id) return 10003;
        if (SendMessageTimeout(window, QueryEndSession, IntPtr.Zero, closeApp, Block, 30000, out answer) == IntPtr.Zero
            || answer == IntPtr.Zero) return 10004;
        if (!process.HasExited && GetWindowThreadProcessId(window, out owner) != 0 && owner == process.Id)
            SendMessageTimeout(window, EndSession, new IntPtr(1), closeApp, Block, 10000, out answer);
        return process.WaitForExit(15000) ? 0 : 1460;
    }

    internal static int StopForRemoval(string folder)
    {
        return Main(new string[] { folder, "--uninstall" });
    }

    static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "--probe-usbip")
            return (int)UsbipProbe.Inspect(12000);
        bool uninstall = args.Length == 2 && args[1] == "--uninstall";
        if (args.Length != 1 && !uninstall) return 10001;
        try
        {
            string folder = Path.GetFullPath(args[0]);
            string exe = Path.Combine(folder, "FDR Flow.exe");
            if (!File.Exists(exe) || (File.GetAttributes(exe) & FileAttributes.ReparsePoint) != 0
                || (!uninstall && !Installed(folder))) return 10001;
            int currentSession = Process.GetCurrentProcess().SessionId;
            foreach (var process in Process.GetProcessesByName("FDR Flow"))
            using (process)
            {
                try
                {
                    if (process.SessionId != currentSession ||
                        !String.Equals(process.MainModule.FileName, exe, StringComparison.OrdinalIgnoreCase)) continue;
                    int result = CloseMixer(process);
                    if (result != 0) return result;
                }
                catch (InvalidOperationException) { if (!process.HasExited) throw; }
            }
            // The UI is a separate process. Let it drain the quit message and
            // release its executable before either uninstaller checks the files.
            string ui = Path.Combine(folder, "UI", "FlowUI.exe");
            foreach (var child in Process.GetProcessesByName("FlowUI"))
            using (child)
            {
                try
                {
                    if (child.SessionId == currentSession &&
                        String.Equals(child.MainModule.FileName, ui, StringComparison.OrdinalIgnoreCase)
                        && !child.WaitForExit(5000)) return 1460;
                }
                catch (InvalidOperationException) { if (!child.HasExited) throw; }
            }
            return 0;
        }
        catch (Exception) { return 10002; }
    }
}
