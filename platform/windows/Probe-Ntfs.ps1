[CmdletBinding()]
param([Parameter(Mandatory)][string]$FixtureParent)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ([IntPtr]::Size -ne 8) { throw 'This native layout probe is x64 only.' }
# This probe operates only on its own synthetic fixture; no app installation.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

public static class QuarkNtfsProbe {
  [StructLayout(LayoutKind.Sequential)]
  struct UNICODE_STRING { public ushort Length; public ushort MaximumLength; public IntPtr Buffer; }
  [StructLayout(LayoutKind.Sequential)]
  struct OBJECT_ATTRIBUTES { public uint Length; public IntPtr RootDirectory; public IntPtr ObjectName; public uint Attributes; public IntPtr SecurityDescriptor; public IntPtr SecurityQualityOfService; }
  [StructLayout(LayoutKind.Sequential)]
  struct IO_STATUS_BLOCK { public IntPtr Status; public UIntPtr Information; }
  [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
  static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr sa, uint creation, uint flags, IntPtr template);
  [DllImport("ntdll.dll")]
  static extern int NtCreateFile(out SafeFileHandle file, uint access, ref OBJECT_ATTRIBUTES attributes, out IO_STATUS_BLOCK io, IntPtr allocationSize, uint fileAttrs, uint share, uint disposition, uint createOptions, IntPtr eaBuffer, uint eaLength);
  [DllImport("ntdll.dll")]
  static extern int NtSetInformationFile(SafeFileHandle file, out IO_STATUS_BLOCK io, IntPtr info, uint length, int infoClass);
  [DllImport("kernel32.dll", SetLastError=true)]
  static extern bool WriteFile(SafeFileHandle file, byte[] bytes, uint len, out uint written, IntPtr overlapped);
  public static SafeFileHandle OpenDirectory(string path, bool deleteAccess) {
    uint access = 0x00100000 | 0x00000001 | 0x00000002 | 0x00000004 | 0x00000020 | 0x00000080;
    if (deleteAccess) access |= 0x00010000;
    SafeFileHandle h = CreateFileW(path, access, 3, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
    if (h.IsInvalid) throw new System.ComponentModel.Win32Exception();
    return h;
  }
  public static int RelativeCreate(SafeFileHandle root, string name, byte[] data) {
    IntPtr chars = Marshal.StringToHGlobalUni(name), p = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(UNICODE_STRING)));
    try {
      UNICODE_STRING str = new UNICODE_STRING { Length = checked((ushort)(name.Length*2)), MaximumLength = checked((ushort)(name.Length*2+2)), Buffer=chars };
      Marshal.StructureToPtr(str,p,false);
      OBJECT_ATTRIBUTES a = new OBJECT_ATTRIBUTES { Length=(uint)Marshal.SizeOf(typeof(OBJECT_ATTRIBUTES)), RootDirectory=root.DangerousGetHandle(), ObjectName=p, Attributes=0x1040 };
      IO_STATUS_BLOCK io; SafeFileHandle h;
      // OBJ_DONT_REPARSE | OBJ_CASE_INSENSITIVE, FILE_CREATE, FILE_OPEN_REPARSE_POINT
      int status = NtCreateFile(out h, 0x00100082, ref a, out io, IntPtr.Zero, 0x80, 0, 2, 0x00200060, IntPtr.Zero, 0);
      if (status >= 0) {
        using(h) {
          uint n; if (!WriteFile(h,data,(uint)data.Length,out n,IntPtr.Zero) || n != data.Length) throw new System.ComponentModel.Win32Exception();
        }
      } else if (h != null) h.Dispose();
      return status;
    } finally { Marshal.FreeHGlobal(p); Marshal.FreeHGlobal(chars); }
  }
  public static int RenameNoReplace(SafeFileHandle stage, SafeFileHandle parent, string leaf) {
    // x64 FILE_RENAME_INFORMATION: BOOLEAN at 0, HANDLE at 8,
    // ULONG FileNameLength at 16, WCHAR FileName at 20. NT class 10.
    byte[] chars=System.Text.Encoding.Unicode.GetBytes(leaf);
    int len=Math.Max(24,20+chars.Length);
    IntPtr p=Marshal.AllocHGlobal(len);
    try {
      for(int i=0;i<len;i++) Marshal.WriteByte(p,i,0);
      Marshal.WriteIntPtr(p,8,parent.DangerousGetHandle());
      Marshal.WriteInt32(p,16,chars.Length);
      Marshal.Copy(chars,0,IntPtr.Add(p,20),chars.Length);
      IO_STATUS_BLOCK io;
      return NtSetInformationFile(stage,out io,p,(uint)len,10);
    } finally { Marshal.FreeHGlobal(p); }
  }
}
'@
function Assert([bool]$condition, [string]$description) {
    if (-not $condition) { throw "Failed: $description" }
    Write-Output "PASS: $description"
}
function Hex([int]$v) { return ('0x{0:X8}' -f $v) }
$parent = Get-Item -LiteralPath $FixtureParent -Force
if (-not $parent.PSIsContainer -or $parent.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Invalid fixture parent' }
$drive = [IO.Path]::GetPathRoot($parent.FullName)
if ((New-Object IO.DriveInfo($drive)).DriveFormat -ne 'NTFS') { throw 'Use a local NTFS volume only' }
$root = Join-Path $parent.FullName ('quark-ntfs-' + [Guid]::NewGuid().ToString('N'))
if (Test-Path -LiteralPath $root) { throw 'Fixture collision' }
$junction = Join-Path $root 'junction'
$outer = Join-Path $root 'outside'
$anchor = $stage = $null
$null = New-Item -Path $root -ItemType Directory
try {
    $null = New-Item -Path $outer -ItemType Directory
    $null = New-Item -Path (Join-Path $root 'stage') -ItemType Directory
    $null = New-Item -Path (Join-Path $root 'occupied') -ItemType Directory
    [IO.File]::WriteAllText((Join-Path $outer 'sentinel.txt'),'untouched')
    $null = New-Item -Path $junction -ItemType Junction -Target $outer
    $anchor = [QuarkNtfsProbe]::OpenDirectory($root,$false)
    $stage = [QuarkNtfsProbe]::OpenDirectory((Join-Path $root 'stage'),$true)
    $bytes = [Text.Encoding]::UTF8.GetBytes('probe')
    $s = [QuarkNtfsProbe]::RelativeCreate($stage,'data.txt',$bytes)
    Assert ($s -ge 0 -and [IO.File]::ReadAllText((Join-Path $root 'stage\data.txt')) -eq 'probe') ('handle-relative FILE_CREATE ' + (Hex $s))
    $s = [QuarkNtfsProbe]::RelativeCreate($stage,'data.txt',[Text.Encoding]::UTF8.GetBytes('overwrite'))
    Assert ($s -lt 0 -and [IO.File]::ReadAllText((Join-Path $root 'stage\data.txt')) -eq 'probe') ('no overwrite ' + (Hex $s))
    $s = [QuarkNtfsProbe]::RelativeCreate($anchor,'junction\unexpected.txt',$bytes)
    Assert ($s -lt 0 -and -not (Test-Path -LiteralPath (Join-Path $outer 'unexpected.txt')) -and [IO.File]::ReadAllText((Join-Path $outer 'sentinel.txt')) -eq 'untouched') ('intermediate junction rejected ' + (Hex $s))
    $marker = [Text.Encoding]::ASCII.GetBytes("[ZoneTransfer]" + [Environment]::NewLine + "ZoneId=3" + [Environment]::NewLine)
    $s = [QuarkNtfsProbe]::RelativeCreate($stage,'data.txt:Zone.Identifier:$DATA',$marker)
    Assert ($s -ge 0 -and (Get-Content -LiteralPath (Join-Path $root 'stage\data.txt') -Stream 'Zone.Identifier' -Raw) -match 'ZoneId=3') ('handle-relative ADS marker creation ' + (Hex $s))
    $s = [QuarkNtfsProbe]::RenameNoReplace($stage,$anchor,'occupied')
    Assert ($s -lt 0 -and (Test-Path -LiteralPath (Join-Path $root 'stage\data.txt')) -and (Test-Path -LiteralPath (Join-Path $root 'occupied') -PathType Container)) ('occupied empty directory not replaced ' + (Hex $s))
    $s = [QuarkNtfsProbe]::RenameNoReplace($stage,$anchor,'published')
    $stage.Dispose(); $stage=$null
    Assert ($s -ge 0 -and -not (Test-Path -LiteralPath (Join-Path $root 'stage')) -and [IO.File]::ReadAllText((Join-Path $root 'published\data.txt')) -eq 'probe') ('same-volume rooted rename into vacant destination ' + (Hex $s))
    Assert ((Get-Content -LiteralPath (Join-Path $root 'published\data.txt') -Stream 'Zone.Identifier' -Raw) -match 'ZoneId=3') 'ADS provenance survives rename'
} finally {
    if ($stage) { $stage.Dispose() }
    if ($anchor) { $anchor.Dispose() }
    if (Test-Path -LiteralPath $junction) {
        $j = Get-Item -LiteralPath $junction -Force
        if ($j.FullName -ceq $junction -and ($j.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            [IO.Directory]::Delete($j.FullName)
        } else { throw 'Unexpected junction target left intact' }
    }
    $owned = Get-Item -LiteralPath $root -Force
    if ($owned.FullName -ceq $root -and $owned.FullName.StartsWith($parent.FullName+'\quark-ntfs-',[StringComparison]::OrdinalIgnoreCase) -and -not ($owned.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $owned.FullName -Recurse -Force
    }
}
Write-Output 'NTFS primitive experiment complete. No user archive, registry or installation modified.'
