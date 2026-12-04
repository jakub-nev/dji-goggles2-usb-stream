# Developer setup on Windows (replaces Zadig; part 2's one-click setup will do the same in the app):
# binds Windows' own WinUSB driver (winusb.inf, Microsoft-signed) to DJI Goggles 2 interface 4, like
# Device Manager's "Update driver > Let me pick > WinUsb Device", then sets DeviceInterfaceGUIDs, which
# nusb needs to find the interface. No certificate, no custom INF. Only for PCs without DJI Assistant.
# Goggles plugged in (USB-A to USB-C), any mode. Dry run lists the candidate drivers; -Install binds:
#   pwsh -File work/scripts/bind-winusb.ps1            (no admin needed)
#   pwsh -File work/scripts/bind-winusb.ps1 -Install   (run as administrator)
# Undo: Device Manager > the goggles' "BULK Interface" (interface 4) > Uninstall device.
# Tested 2026-12-04 on Windows 11 (the GUID step then ran separately). Log: bind-winusb.log next to this script.
param([switch]$Install)
$log = Join-Path $PSScriptRoot 'bind-winusb.log'
Start-Transcript -Path $log -Append | Out-Null
try {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class Bind {
    [StructLayout(LayoutKind.Sequential)]
    public struct SP_DEVINFO_DATA { public int cbSize; public Guid ClassGuid; public int DevInst; public IntPtr Reserved; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct SP_DEVINSTALL_PARAMS {
        public int cbSize; public int Flags; public int FlagsEx; public IntPtr hwndParent; public IntPtr InstallMsgHandler;
        public IntPtr InstallMsgHandlerContext; public IntPtr FileQueue; public IntPtr ClassInstallReserved; public int Reserved;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string DriverPath;
    }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct SP_DRVINFO_DATA {
        public int cbSize; public int DriverType; public IntPtr Reserved;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Description;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string MfgName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string ProviderName;
        public long DriverDate; public long DriverVersion;
    }
    [DllImport("setupapi.dll", SetLastError = true)] static extern IntPtr SetupDiCreateDeviceInfoList(IntPtr classGuid, IntPtr hwnd);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool SetupDiOpenDeviceInfoW(IntPtr set, string id, IntPtr hwnd, int flags, ref SP_DEVINFO_DATA d);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool SetupDiGetDeviceInstallParamsW(IntPtr set, ref SP_DEVINFO_DATA d, ref SP_DEVINSTALL_PARAMS p);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool SetupDiSetDeviceInstallParamsW(IntPtr set, ref SP_DEVINFO_DATA d, ref SP_DEVINSTALL_PARAMS p);
    [DllImport("setupapi.dll", SetLastError = true)] static extern bool SetupDiBuildDriverInfoList(IntPtr set, ref SP_DEVINFO_DATA d, int type);
    [DllImport("setupapi.dll", SetLastError = true)] static extern bool SetupDiDestroyDriverInfoList(IntPtr set, ref SP_DEVINFO_DATA d, int type);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool SetupDiEnumDriverInfoW(IntPtr set, ref SP_DEVINFO_DATA d, int type, int index, ref SP_DRVINFO_DATA drv);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool SetupDiSetSelectedDriverW(IntPtr set, ref SP_DEVINFO_DATA d, ref SP_DRVINFO_DATA drv);
    [DllImport("setupapi.dll", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool SetupDiSetDeviceRegistryPropertyW(IntPtr set, ref SP_DEVINFO_DATA d, int prop, byte[] buf, int size);
    [DllImport("newdev.dll", SetLastError = true)] static extern bool DiInstallDevice(IntPtr hwnd, IntPtr set, ref SP_DEVINFO_DATA d, ref SP_DRVINFO_DATA drv, int flags, out bool reboot);
    [DllImport("setupapi.dll")] static extern bool SetupDiDestroyDeviceInfoList(IntPtr set);

    const int DI_ENUMSINGLEINF = 0x10000, DI_FLAGSEX_ALLOWEXCLUDEDDRVS = 0x800, SPDIT_CLASSDRIVER = 1, SPDRP_CLASSGUID = 8;
    const string USB_DEVICE_CLASS = "{88BAE032-5A81-49F0-BC3D-A4FF138216D6}";

    static string Err(string what) { return what + " failed: error " + Marshal.GetLastWin32Error(); }

    // The winusb.inf driver nodes offered for the device, by index; the WinUSB node's index or -1.
    static int Candidates(IntPtr set, ref SP_DEVINFO_DATA d, StringBuilder log) {
        var p = new SP_DEVINSTALL_PARAMS { cbSize = Marshal.SizeOf<SP_DEVINSTALL_PARAMS>() };
        if (!SetupDiGetDeviceInstallParamsW(set, ref d, ref p)) { log.AppendLine(Err("get install params")); return -1; }
        p.Flags |= DI_ENUMSINGLEINF;
        p.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
        p.DriverPath = Environment.ExpandEnvironmentVariables(@"%SystemRoot%\INF\winusb.inf");
        if (!SetupDiSetDeviceInstallParamsW(set, ref d, ref p)) { log.AppendLine(Err("set install params")); return -1; }
        if (!SetupDiBuildDriverInfoList(set, ref d, SPDIT_CLASSDRIVER)) { log.AppendLine(Err("build driver list")); return -1; }
        int found = -1;
        for (int i = 0; ; i++) {
            var drv = new SP_DRVINFO_DATA { cbSize = Marshal.SizeOf<SP_DRVINFO_DATA>() };
            if (!SetupDiEnumDriverInfoW(set, ref d, SPDIT_CLASSDRIVER, i, ref drv)) break;
            log.AppendLine("  driver " + i + ": " + drv.Description + " | " + drv.MfgName + " | " + drv.ProviderName);
            if (found < 0 && drv.ProviderName == "Microsoft") found = i;
        }
        return found;
    }

    public static string Run(string instanceId, bool install) {
        var log = new StringBuilder();
        IntPtr set = SetupDiCreateDeviceInfoList(IntPtr.Zero, IntPtr.Zero);
        try {
            var d = new SP_DEVINFO_DATA { cbSize = Marshal.SizeOf<SP_DEVINFO_DATA>() };
            if (!SetupDiOpenDeviceInfoW(set, instanceId, IntPtr.Zero, 0, ref d)) return Err("open " + instanceId);
            log.AppendLine("device " + instanceId + ", class " + d.ClassGuid);
            int pick = Candidates(set, ref d, log);
            if (pick < 0 && install) {
                // no class yet: give it the USBDevice class, as Device Manager does when you pick "Universal Serial Bus devices"
                byte[] guid = Encoding.Unicode.GetBytes(USB_DEVICE_CLASS + "\0");
                bool ok = SetupDiSetDeviceRegistryPropertyW(set, ref d, SPDRP_CLASSGUID, guid, guid.Length);
                log.AppendLine(ok ? "class set to USBDevice " + d.ClassGuid : Err("set class"));
                SetupDiDestroyDriverInfoList(set, ref d, SPDIT_CLASSDRIVER);
                pick = Candidates(set, ref d, log);
            }
            if (pick < 0) return log.Append("no WinUSB driver offered").ToString();
            if (!install) return log.Append("dry run: would install driver " + pick).ToString();
            var sel = new SP_DRVINFO_DATA { cbSize = Marshal.SizeOf<SP_DRVINFO_DATA>() };
            if (!SetupDiEnumDriverInfoW(set, ref d, SPDIT_CLASSDRIVER, pick, ref sel)) return log.Append(Err("re-enum")).ToString();
            if (!SetupDiSetSelectedDriverW(set, ref d, ref sel)) return log.Append(Err("select driver")).ToString();
            bool reboot;
            if (!DiInstallDevice(IntPtr.Zero, set, ref d, ref sel, 0, out reboot)) return log.Append(Err("install")).ToString();
            return log.Append("installed " + sel.Description + (reboot ? " (reboot needed)" : "")).ToString();
        } finally { SetupDiDestroyDeviceInfoList(set); }
    }
}
'@
$dev = Get-PnpDevice -PresentOnly | Where-Object InstanceId -like 'USB\VID_2CA3&PID_0020&MI_04\*' | Select-Object -First 1
if (-not $dev) { "goggles interface 4 not found: plug the goggles in"; exit 1 }
# never replace another driver: with DJI Assistant installed, interface 4 has DJI's libusb0 driver,
# which DJI Assistant and its firmware updates need (the app will use that driver as it is)
$service = (Get-PnpDeviceProperty -InstanceId $dev.InstanceId -KeyName 'DEVPKEY_Device_Service' -ErrorAction SilentlyContinue).Data
if ($service -and $service -ne 'WinUSB') { "interface 4 already uses the $service driver (DJI Assistant?): leaving it alone"; exit 1 }
$result = [Bind]::Run($dev.InstanceId, $Install.IsPresent)
$result
if ($Install -and ($result -split "`n")[-1] -like 'installed*') {
    # goggles-stream's interface GUID; any fixed GUID works, nusb only needs one to be there
    $key = "HKLM:\SYSTEM\CurrentControlSet\Enum\$($dev.InstanceId)\Device Parameters"
    New-ItemProperty -Path $key -Name DeviceInterfaceGUIDs -PropertyType MultiString -Value @('{6990E3ED-001A-4873-985E-CCDBEEF076AE}') -Force | Out-Null
    pnputil /restart-device "$($dev.InstanceId)"
}
} finally { Stop-Transcript | Out-Null }
