# Tries Driftbar against full-screen games and, on a throwaway computer, against signing in.
#
#   .\tests\desktop.ps1 -Exe .\target\release\driftbar.exe
#
# Quit Driftbar first. The screen goes dark for a few seconds, several times.
# -SignIn ends Explorer to act out a sign-in; GitHub runs that, do not do it on your own computer.
# -Keys presses the real Windows key and Alt+Space; it needs a build with --features demo.
param([Parameter(Mandatory)] [string] $Exe, [string] $Out = "$env:TEMP\driftbar-desktop", [switch] $SignIn, [switch] $Keys)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
for ($i = 0; $i -lt 20 -and (Get-Process driftbar -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 500 } # its helpers may still be closing
if (Get-Process driftbar -ErrorAction SilentlyContinue) { throw 'Driftbar is running. Quit it first.' }

$failed = 0
function Check([string] $what, [bool] $ok) {
    if ($ok) { Write-Host "  ok      $what" } else { Write-Host "  FAILED  $what   (in front: $([Win]::Class([Win]::GetForegroundWindow())))"; $script:failed++ }
}

Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices; using System.Threading; using System.Diagnostics;
public static class Win {
    [DllImport("user32", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
    [DllImport("user32")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32")] public static extern bool IsIconic(IntPtr h);
    [DllImport("user32")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("shell32")] static extern UIntPtr SHAppBarMessage(uint m, ref ABD d);
    [StructLayout(LayoutKind.Sequential)] struct ABD { public uint cb; public IntPtr h; public uint msg, edge; public int l, t, r, b; public IntPtr lp; }
    public static bool AutoHide() { var d = new ABD(); d.cb = (uint)Marshal.SizeOf(d); return ((ulong)SHAppBarMessage(4, ref d) & 1) != 0; }
    public static string Class(IntPtr h) { var s = new StringBuilder(256); GetClassName(h, s, 256); return s.ToString(); }
    [DllImport("user32")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    public static void Key(byte vk, bool up) { keybd_event(vk, 0, (vk >= 0x5B && vk <= 0x5C ? 1u : 0u) | (up ? 2u : 0u), UIntPtr.Zero); }
    public static void Press(byte hold, byte tap, int ms) { Key(hold, false); Thread.Sleep(40); if (tap != 0) { Key(tap, false); Thread.Sleep(40); Key(tap, true); } Thread.Sleep(ms); Key(hold, true); }
    // PowerShell turns a missing string into an empty one, so the look-ups are done here.
    public static IntPtr ByClass(string c) { return FindWindow(c, null); }
    public static IntPtr ByTitle(string t) { return FindWindow(null, t); }
    public static bool Visible(string c) { var h = FindWindow(c, null); return h != IntPtr.Zero && IsWindowVisible(h); }
    // How many milliseconds, out of `ms`, a window was there to be seen; it also reports when the bar first was.
    public static int BarAt;
    public static int Seen(string c, int ms) {
        var w = Stopwatch.StartNew(); long last = 0; double seen = 0; BarAt = -1;
        while (w.ElapsedMilliseconds < ms) {
            Thread.Sleep(2); long now = w.ElapsedMilliseconds;
            if (Visible(c)) seen += now - last;
            if (BarAt < 0 && Visible("DriftbarBar")) BarAt = (int)now;
            last = now;
        }
        return (int)seen;
    }
}
'@

New-Item -ItemType Directory -Force "$Out\data\Driftbar" | Out-Null
Remove-Item "$Out\data\Driftbar\*" -Recurse -Force -ErrorAction SilentlyContinue
$game = "$Out\fakegame.exe"
if (-not (Test-Path $game)) {
    Add-Type -OutputAssembly $game -OutputType WindowsApplication -ReferencedAssemblies System.Windows.Forms, System.Drawing @'
using System; using System.Drawing; using System.Windows.Forms; using System.Runtime.InteropServices;
class Game : Form {
    [DllImport("user32")] static extern void SwitchToThisWindow(IntPtr h, bool alt);
    [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [STAThread] static void Main(string[] a) { Application.Run(new Game(a[0])); }
    Game(string kind) {
        // stays: a borderless window that keeps its place. quick, slow: minimise when they lose the keyboard.
        // stubborn: takes the keyboard back twice first, as some do while they change the screen.
        Text = "Fake game"; BackColor = Color.Black; FormBorderStyle = FormBorderStyle.None;
        StartPosition = FormStartPosition.Manual; Bounds = Screen.PrimaryScreen.Bounds; TopMost = kind != "stays";
        int again = kind == "stubborn" ? 2 : 0;
        bool ready = false;
        var t = new Timer(); t.Interval = kind == "slow" ? 400 : 60;
        t.Tick += delegate {
            t.Stop();
            if (again-- > 0) { SwitchToThisWindow(Handle, true); SetForegroundWindow(Handle); return; }
            WindowState = FormWindowState.Minimized;
        };
        // Windows only lets a program come forward after some input; a key without a meaning will do.
        Shown += delegate { keybd_event(0xE8, 0, 0, UIntPtr.Zero); keybd_event(0xE8, 0, 2, UIntPtr.Zero); SetForegroundWindow(Handle); SwitchToThisWindow(Handle, true); ready = true; };
        Deactivate += delegate {
            if (!ready || kind == "stays") return;
            if (kind == "quick") WindowState = FormWindowState.Minimized; else t.Start();
        };
        var end = new Timer(); end.Interval = 20000; end.Tick += delegate { Close(); }; end.Start();
    }
}
'@
}

$real = $env:LOCALAPPDATA
$env:LOCALAPPDATA = "$Out\data"
$env:DRIFTBAR_TEST = 1 # a copy being tried must not register to start with Windows
$p = $null; $g = $null; $behind = $null
try {
    if ($SignIn) {
        Write-Host 'Starting with Windows'
        $run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
        if (-not (Test-Path $run)) { New-Item $run -Force | Out-Null }
        Set-ItemProperty $run Driftbar "`"$Exe`"" # as version 0.1.0 did it
        $env:DRIFTBAR_TEST = $null
        $p = Start-Process $Exe -PassThru
        Start-Sleep 6
        & $Exe --quit; $null = $p.WaitForExit(10000)
        $env:DRIFTBAR_TEST = 1
        $task = Get-ScheduledTask "Driftbar $env:USERNAME" -ErrorAction SilentlyContinue
        Check 'a task at sign-in starts it' ($task -and $task.Actions[0].Execute -eq $Exe)
        Check 'and the slow way is gone' (-not (Get-ItemProperty $run).Driftbar)
        if ($task) {
            Start-ScheduledTask $task.TaskName
            Start-Sleep 5
            Check 'the task works' ([Win]::Visible('DriftbarBar'))
            & $Exe --quit; Start-Sleep 3
            Unregister-ScheduledTask $task.TaskName -Confirm:$false
        }
        Get-Process driftbar -ErrorAction SilentlyContinue | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue

        Write-Host 'Signing in'
        # As the last session left it: hidden, with a note of how it was.
        [IO.File]::WriteAllText("$Out\data\Driftbar\taskbar.txt", "autohide=0`n")
        # Explorer comes back by itself if it is only ended.
        Set-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon' AutoRestartShell 0
        Get-Process explorer -ErrorAction SilentlyContinue | Stop-Process -Force
        Start-Sleep 2
        Check 'there is no taskbar yet' ([Win]::ByClass('Shell_TrayWnd') -eq [IntPtr]::Zero)
        $p = Start-Process $Exe -PassThru
        Start-Sleep -Milliseconds 300
        Start-Process explorer.exe
        $seen = [Win]::Seen('Shell_TrayWnd', 20000)
        Check 'Driftbar is there without waiting for Windows' ([Win]::BarAt -ge 0 -and [Win]::BarAt -lt 3000)
        Check 'Windows made its taskbar' ([Win]::ByClass('Shell_TrayWnd') -ne [IntPtr]::Zero)
        Check "Windows' taskbar was in view for less than a tenth of a second" ($seen -lt 100)
        Write-Host "          $seen ms; the bar came $([Win]::BarAt) ms after it was started"
        Check 'and it is hidden now' (-not [Win]::Visible('Shell_TrayWnd'))
    } else {
        $p = Start-Process $Exe -PassThru
        $null = [Win]::Seen('Shell_TrayWnd', 2500)
        Write-Host "          the bar came $([Win]::BarAt) ms after it was started"
    }

    $bar = [Win]::ByClass('DriftbarBar')
    # A console behind the games: Windows hands it the keyboard, and it is the hardest to get it back from.
    $behind = Start-Process conhost.exe 'cmd.exe /k title Behind the game' -PassThru
    Start-Sleep 1
    foreach ($kind in 'stays', 'quick', 'slow', 'stubborn') {
        Write-Host "A game that is '$kind'"
        $g = Start-Process $game $kind -PassThru
        Start-Sleep -Milliseconds 1800
        $w = [Win]::ByTitle('Fake game')
        if ([Win]::GetForegroundWindow() -ne $w) { Check 'the game came to the front' $false; Write-Host "          in front: $([Win]::Class([Win]::GetForegroundWindow()))"; $g.Kill(); continue }
        Check 'the bar makes way for it' (-not [Win]::Visible('DriftbarBar'))
        $null = [Win]::PostMessage($bar, 0x8004, [IntPtr]::Zero, [IntPtr]::Zero) # a tap of the Windows key
        Start-Sleep -Milliseconds 2200
        Check 'one tap opens Start' ([Win]::Visible('DriftbarPanel'))
        Check 'and it has the keyboard' ([Win]::Class([Win]::GetForegroundWindow()) -eq 'DriftbarPanel')
        Check 'the bar is back' ([Win]::Visible('DriftbarBar'))
        Start-Sleep -Milliseconds 600
        $null = [Win]::PostMessage($bar, 0x8004, [IntPtr]::Zero, [IntPtr]::Zero)
        Start-Sleep -Milliseconds 500
        Check 'the next tap closes it' (-not [Win]::Visible('DriftbarPanel'))
        if ([Win]::IsIconic($w)) { Check 'the keyboard is not left with the minimised game' ([Win]::GetForegroundWindow() -ne $w) }
        else { Check 'the game has the keyboard again' ([Win]::GetForegroundWindow() -eq $w) }
        $g.Kill(); $null = $g.WaitForExit(3000)
        Start-Sleep -Milliseconds 300
    }

    if ($Keys) {
        foreach ($try in @('the Windows key', 0x5B, 0, 60), @('the right Windows key', 0x5C, 0, 60), @('Alt+Space, held a while', 0x12, 0x20, 500)) {
            Write-Host "Pressing $($try[0]) in a game"
            $g = Start-Process $game quick -PassThru
            Start-Sleep -Milliseconds 1800
            Check 'the game is in front' ([Win]::GetForegroundWindow() -eq [Win]::ByTitle('Fake game'))
            [Win]::Press($try[1], $try[2], $try[3])
            Start-Sleep -Milliseconds 1500
            Check 'one press opens it, with the keyboard' ([Win]::Class([Win]::GetForegroundWindow()) -eq 'DriftbarPanel')
            [Win]::Press($try[1], $try[2], 60)
            Start-Sleep -Milliseconds 600
            Check 'another closes it' (-not [Win]::Visible('DriftbarPanel'))
            $g.Kill(); $null = $g.WaitForExit(3000)
        }
        Write-Host 'Shortcuts with the Windows key'
        [Win]::Press(0x5B, 0x87, 60) # Win+F24 does nothing in Windows
        Start-Sleep -Milliseconds 700
        Check 'do not open Start' (-not [Win]::Visible('DriftbarPanel'))
        [Win]::Press(0x5B, 0, 60)
        Start-Sleep -Milliseconds 700
        Check 'and the key works after one' ([Win]::Visible('DriftbarPanel'))
        [Win]::Press(0x5B, 0, 60)
        Start-Sleep -Milliseconds 700
    }

    Check 'it is still running' (-not $p.HasExited)
    & $Exe --quit
    Check 'it quits when asked' ($p.WaitForExit(10000))
    Start-Sleep 1
    Check 'the taskbar is back' ([Win]::Visible('Shell_TrayWnd'))
    if ($SignIn) { Check 'and set as it was' (-not [Win]::AutoHide()) }
    $back = 0
    foreach ($ms in 300, 450, 600, 750, 900, 1050) {
        $p = Start-Process $Exe -PassThru
        Start-Sleep -Milliseconds $ms
        & $Exe --quit; $null = $p.WaitForExit(10000)
        Start-Sleep -Milliseconds 700
        if ([Win]::Visible('Shell_TrayWnd')) { $back++ }
    }
    Check "and after quitting early, each time ($back of 6)" ($back -eq 6)
    Check 'nothing crashed' (-not (Test-Path "$Out\data\Driftbar\crash.txt"))
    if (Test-Path "$Out\data\Driftbar\crash.txt") { Get-Content "$Out\data\Driftbar\crash.txt" }
} finally {
    if ($g -and -not $g.HasExited) { $g.Kill() }
    if ($behind -and -not $behind.HasExited) { $behind.Kill() }
    if ($p -and -not $p.HasExited) { & $Exe --quit; if (-not $p.WaitForExit(10000)) { $p.Kill() } }
    $env:LOCALAPPDATA = $real; $env:DRIFTBAR_TEST = $null
}
if ($failed) { Write-Host "$failed checks failed"; exit 1 }
Write-Host 'Everything works.'
