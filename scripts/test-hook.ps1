# Checks tray_hook.dll against a throwaway window in another PowerShell process,
# without touching Explorer: hooks that process's thread, pings it, sends it a
# Shell_NotifyIcon-shaped WM_COPYDATA, and checks the report that arrives at a
# stand-in listener window. Run it while System Tray 2.0 isn't running, since
# both create the listener window the hook looks for.
param([Parameter(Mandatory)][string]$DllPath)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
# The hooked process and this one keep the DLL loaded, so test copies go to %TEMP%.
$work = Join-Path $env:TEMP 'system-tray-2-hook-test'
New-Item -ItemType Directory -Force $work | Out-Null
$staged = Join-Path $work ("tray_hook-test-{0}.dll" -f [DateTime]::Now.Ticks)
Copy-Item $DllPath $staged

Add-Type -TypeDefinition @"
using System;
using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using System.Threading;

public static class Harness {
    delegate IntPtr WndProc(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct WNDCLASSEX {
        public uint cbSize; public uint style; public WndProc lpfnWndProc; public int cbClsExtra; public int cbWndExtra;
        public IntPtr hInstance; public IntPtr hIcon; public IntPtr hCursor; public IntPtr hbrBackground;
        public string lpszMenuName; public string lpszClassName; public IntPtr hIconSm;
    }
    [StructLayout(LayoutKind.Sequential)] public struct COPYDATASTRUCT { public IntPtr dwData; public int cbData; public IntPtr lpData; }
    [StructLayout(LayoutKind.Sequential)] struct MSG { public IntPtr hwnd; public uint message; public IntPtr wParam; public IntPtr lParam; public uint time; public int x; public int y; }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern ushort RegisterClassEx(ref WNDCLASSEX wc);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateWindowEx(uint ex, string cls, string title, uint style, int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
    [DllImport("user32.dll")] static extern IntPtr DefWindowProc(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] static extern int GetMessage(out MSG msg, IntPtr hwnd, uint min, uint max);
    [DllImport("user32.dll")] static extern IntPtr DispatchMessage(ref MSG msg);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern IntPtr GetModuleHandle(string name);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] public static extern IntPtr LoadLibrary(string path);
    [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)] public static extern IntPtr GetProcAddress(IntPtr module, string name);
    [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr SetWindowsHookEx(int id, IntPtr procedure, IntPtr module, uint thread);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool UnhookWindowsHookEx(IntPtr hook);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern uint RegisterWindowMessage(string name);
    [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint message, IntPtr wParam, ref COPYDATASTRUCT lParam, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll", SetLastError = true, EntryPoint = "SendMessageTimeoutW")] public static extern IntPtr SendMessageTimeoutPlain(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam, uint flags, uint timeout, out IntPtr result);

    public sealed class Received { public long Kind; public long WParam; public byte[] Bytes; }
    public static readonly ConcurrentQueue<Received> Inbox = new ConcurrentQueue<Received>();
    static WndProc keepAlive;

    public static void StartListener() {
        var ready = new ManualResetEvent(false);
        var thread = new Thread(() => {
            keepAlive = ListenerProc;
            var wc = new WNDCLASSEX { cbSize = (uint)Marshal.SizeOf(typeof(WNDCLASSEX)), lpfnWndProc = keepAlive, hInstance = GetModuleHandle(null), lpszClassName = "SystemTray2.HookListener" };
            if (RegisterClassEx(ref wc) == 0) { throw new Exception("RegisterClassEx failed " + Marshal.GetLastWin32Error()); }
            var window = CreateWindowEx(0, "SystemTray2.HookListener", null, 0, 0, 0, 0, 0, new IntPtr(-3), IntPtr.Zero, wc.hInstance, IntPtr.Zero);
            if (window == IntPtr.Zero) { throw new Exception("CreateWindowEx failed " + Marshal.GetLastWin32Error()); }
            ready.Set();
            MSG msg;
            while (GetMessage(out msg, IntPtr.Zero, 0, 0) > 0) { DispatchMessage(ref msg); }
        });
        thread.IsBackground = true;
        thread.Start();
        ready.WaitOne();
    }

    static IntPtr ListenerProc(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam) {
        if (message != 0x004A) { return DefWindowProc(hwnd, message, wParam, lParam); }
        var copyData = (COPYDATASTRUCT)Marshal.PtrToStructure(lParam, typeof(COPYDATASTRUCT));
        var bytes = new byte[copyData.cbData];
        if (copyData.cbData > 0) { Marshal.Copy(copyData.lpData, bytes, 0, copyData.cbData); }
        Inbox.Enqueue(new Received { Kind = copyData.dwData.ToInt64(), WParam = wParam.ToInt64(), Bytes = bytes });
        return new IntPtr(1);
    }

    public static IntPtr SendCopyData(IntPtr target, long kind, IntPtr wParam, byte[] payload) {
        var buffer = Marshal.AllocHGlobal(payload.Length);
        try {
            Marshal.Copy(payload, 0, buffer, payload.Length);
            var copyData = new COPYDATASTRUCT { dwData = new IntPtr(kind), cbData = payload.Length, lpData = buffer };
            IntPtr result;
            if (SendMessageTimeout(target, 0x004A, wParam, ref copyData, 0x2, 4000, out result) == IntPtr.Zero) {
                throw new Exception("SendMessageTimeout(WM_COPYDATA) failed " + Marshal.GetLastWin32Error());
            }
            return result;
        } finally { Marshal.FreeHGlobal(buffer); }
    }
}
"@

$handleFile = Join-Path $work 'fake-tray-handle.txt'
Remove-Item $handleFile -ErrorAction SilentlyContinue
$fake = Start-Process powershell -ArgumentList '-NoProfile', '-STA', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $here 'fake-tray.ps1'), '-HandleFile', $handleFile -WindowStyle Hidden -PassThru
$failures = 0
function Check([string]$name, [bool]$passed, [string]$detail) {
    if ($passed) { "PASS $name" } else { "FAIL $name : $detail"; $script:failures++ }
}
try {
    $deadline = (Get-Date).AddSeconds(15)
    while (-not (Test-Path $handleFile) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
    $fakeWindow = [IntPtr][long](Get-Content $handleFile)
    $fakeProcessId = 0
    $fakeThread = [Harness]::GetWindowThreadProcessId($fakeWindow, [ref]$fakeProcessId)
    "fake tray: hwnd=0x{0:x} pid={1} thread={2} (harness pid {3})" -f $fakeWindow.ToInt64(), $fakeProcessId, $fakeThread, $PID

    [Harness]::StartListener()
    $module = [Harness]::LoadLibrary($staged)
    $procedure = [Harness]::GetProcAddress($module, 'tray_hook_procedure')
    Check 'export found' ($procedure -ne [IntPtr]::Zero) 'GetProcAddress returned null'
    $hook = [Harness]::SetWindowsHookEx(12, $procedure, $module, $fakeThread)
    Check 'hook installed' ($hook -ne [IntPtr]::Zero) ("SetWindowsHookEx error " + [Runtime.InteropServices.Marshal]::GetLastWin32Error())

    $ping = [Harness]::RegisterWindowMessage('SystemTray2.HookPing')
    $ignored = [IntPtr]::Zero
    [void][Harness]::SendMessageTimeoutPlain($fakeWindow, $ping, [IntPtr]::Zero, [IntPtr]::Zero, 0x2, 4000, [ref]$ignored)
    Start-Sleep -Milliseconds 300
    $received = $null
    $gotPong = [Harness]::Inbox.TryDequeue([ref]$received)
    Check 'pong' ($gotPong -and $received.Kind -eq 0x53543202 -and $received.WParam -eq $fakeWindow.ToInt64()) "got kind=$($received.Kind) wparam=$($received.WParam)"

    # A Shell_NotifyIcon-shaped payload: signature, NIM_MODIFY, then a recognizable pattern.
    $payload = New-Object byte[] 964
    [BitConverter]::GetBytes([uint32]0x34753423).CopyTo($payload, 0)
    [BitConverter]::GetBytes([uint32]1).CopyTo($payload, 4)
    for ($i = 8; $i -lt $payload.Length; $i++) { $payload[$i] = [byte]($i % 251) }
    $result = [Harness]::SendCopyData($fakeWindow, 1, [IntPtr]0x1234, $payload)
    Start-Sleep -Milliseconds 300
    $gotReport = [Harness]::Inbox.TryDequeue([ref]$received)
    Check 'report arrived' ($gotReport -and $received.Kind -eq 0x53543201) "got=$gotReport kind=$($received.Kind)"
    if ($gotReport) {
        $explorerResult = [BitConverter]::ToInt64($received.Bytes, 0)
        $callerWParam = [BitConverter]::ToUInt64($received.Bytes, 8)
        $reportedPayload = $received.Bytes[16..($received.Bytes.Length - 1)]
        Check 'report window' ($received.WParam -eq $fakeWindow.ToInt64()) "wparam=$($received.WParam)"
        Check 'report result matches the window procedure' ($explorerResult -eq $result.ToInt64()) "reported $explorerResult, window returned $result"
        Check 'report caller wParam' ($callerWParam -eq 0x1234) "got $callerWParam"
        Check 'payload intact' (($reportedPayload.Length -eq 964) -and -not (Compare-Object $reportedPayload $payload -SyncWindow 0)) "length $($reportedPayload.Length)"
    }

    [void][Harness]::SendCopyData($fakeWindow, 3, [IntPtr]::Zero, $payload)
    Start-Sleep -Milliseconds 300
    Check 'other copy data ignored' (-not [Harness]::Inbox.TryDequeue([ref]$received)) "got kind=$($received.Kind)"

    Check 'unhooked' ([Harness]::UnhookWindowsHookEx($hook)) 'UnhookWindowsHookEx failed'
    Check 'fake tray still alive' (-not $fake.HasExited) 'the hooked process exited'
} finally {
    Stop-Process -Id $fake.Id -ErrorAction SilentlyContinue
}
"{0} failure(s)" -f $failures
