# Run independently of WSL. Stop by creating the adjacent .stop file.
param(
    [Parameter(Mandatory)] [string] $OutputPath,
    [ValidateRange(1, 86400)] [int] $Seconds = 7200,
    [switch] $KeepAwake
)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class HostMemory {
    [StructLayout(LayoutKind.Sequential)]
    public struct Status {
        public uint Size, Load;
        public ulong Total, Available, CommitLimit, CommitFree, Virtual, VirtualFree, Extended;
    }
    [DllImport("kernel32.dll")]
    public static extern bool GlobalMemoryStatusEx(ref Status status);
    [DllImport("kernel32.dll")]
    public static extern uint SetThreadExecutionState(uint flags);
}
'@
$status = New-Object HostMemory+Status
$status.Size = [Runtime.InteropServices.Marshal]::SizeOf($status)
$path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputPath)
$stop = "$path.stop"
$clock = [Diagnostics.Stopwatch]::StartNew()
$stream = [IO.File]::Open($path, 'CreateNew', 'Write', 'ReadWrite')
$writer = [IO.StreamWriter]::new($stream)
$awake = $false
try {
    if ($KeepAwake) {
        # ES_CONTINUOUS | ES_SYSTEM_REQUIRED. Leave display sleep and user sleep commands alone.
        $awake = [HostMemory]::SetThreadExecutionState(2147483649) -ne 0
        if (!$awake) { throw 'Could not request an awake system for the measurement' }
    }
    $writer.AutoFlush = $true
    $writer.WriteLine('unix_ms,available_mib,commit_free_mib,wsl_working_set_mib')
    while ($clock.Elapsed.TotalSeconds -lt $Seconds -and ![IO.File]::Exists($stop)) {
        if (![HostMemory]::GlobalMemoryStatusEx([ref]$status)) { throw 'Memory query failed' }
        $time = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
        $wsl = [Diagnostics.Process]::GetProcessesByName('vmmemWSL')
        $workingSet = if ($wsl.Length -eq 1) { [Math]::Floor($wsl[0].WorkingSet64 / 1MB) } else { '' }
        $writer.WriteLine("$time,$([Math]::Floor($status.Available / 1MB)),$([Math]::Floor($status.CommitFree / 1MB)),$workingSet")
        Start-Sleep -Milliseconds 1000
    }
} finally {
    if ($awake) { [void][HostMemory]::SetThreadExecutionState(2147483648) }
    $writer.Dispose()
}
