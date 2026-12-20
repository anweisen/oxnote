param([Parameter(Mandatory)][string]$Executable)
$ErrorActionPreference = 'Stop'

# Read the resource table without starting the app. GPUI requests icon group 1.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Resources {
  [DllImport("kernel32", CharSet = CharSet.Unicode)]
  public static extern IntPtr LoadLibraryEx(string path, IntPtr file, uint flags);
  [DllImport("kernel32", CharSet = CharSet.Unicode)]
  static extern IntPtr FindResource(IntPtr module, IntPtr id, IntPtr type);
  [DllImport("kernel32")]
  static extern IntPtr LoadResource(IntPtr module, IntPtr resource);
  [DllImport("kernel32")]
  static extern IntPtr LockResource(IntPtr handle);
  [DllImport("kernel32")]
  static extern uint SizeofResource(IntPtr module, IntPtr resource);

  public static byte[] Read(IntPtr module, int id, int type) {
    var resource = FindResource(module, (IntPtr)id, (IntPtr)type);
    if (resource == IntPtr.Zero) throw new Exception(string.Format("Missing resource {0}/{1}", type, id));
    var data = new byte[SizeofResource(module, resource)];
    Marshal.Copy(LockResource(LoadResource(module, resource)), data, 0, data.Length);
    return data;
  }
}
'@
$module = [Resources]::LoadLibraryEx((Resolve-Path $Executable).Path, [IntPtr]::Zero, 2)
if ($module -eq [IntPtr]::Zero) { throw "Cannot load resources from $Executable" }
$group = [Resources]::Read($module, 1, 14)
$ico = [IO.File]::ReadAllBytes("$PSScriptRoot/../crates/oxnote-desktop/oxnote.ico")
$count = [BitConverter]::ToUInt16($ico, 4)
if ([BitConverter]::ToUInt16($group, 4) -ne $count) { throw 'Wrong icon count' }
for ($i = 0; $i -lt $count; $i++) {
  $entry = 6 + 16 * $i
  $item = 6 + 14 * $i
  $id = [BitConverter]::ToUInt16($group, $item + 12)
  $png = [Resources]::Read($module, $id, 3)
  $length = [BitConverter]::ToInt32($ico, $entry + 8)
  $offset = [BitConverter]::ToInt32($ico, $entry + 12)
  if ($group[$item] -ne $ico[$entry] -or $group[$item + 1] -ne $ico[$entry + 1] -or
      [Convert]::ToBase64String($png) -cne [Convert]::ToBase64String($ico, $offset, $length)) {
    throw "Wrong icon frame $i"
  }
}
