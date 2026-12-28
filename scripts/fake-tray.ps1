# A hidden window for test-hook.ps1 to hook. Writes its handle to -HandleFile.
param([Parameter(Mandatory)][string]$HandleFile)
Add-Type -AssemblyName System.Windows.Forms
$window = New-Object System.Windows.Forms.NativeWindow
$window.CreateHandle((New-Object System.Windows.Forms.CreateParams))
Set-Content -Path $HandleFile -Value $window.Handle.ToInt64()
[System.Windows.Forms.Application]::Run()
