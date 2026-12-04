; Goggles 2 Stream installer (Inno Setup 6). Per-user: no admin prompt; nothing from DJI.
; Build: cargo build --release -p goggles-stream, then
;   ISCC /DAppVersion=0.2.0 installer\goggles2stream.iss   ->  target\installer\Goggles2Stream-setup.exe
; The name is a placeholder until the owner chooses one (also APP_NAME in crates/goggles-stream/src/gui.rs).
#define AppName "Goggles 2 Stream"
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{32A585AA-9668-4AB8-937E-F7B44CB328DC}
AppName={#AppName}
AppVersion={#AppVersion}
DefaultDirName={autopf}\Goggles2Stream
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\LICENSE
OutputDir=..\target\installer
OutputBaseFilename=Goggles2Stream-setup
UninstallDisplayIcon={app}\goggles-stream.exe
SetupIconFile=..\crates\goggles-stream\assets\goggles-stream.ico
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\target\release\goggles-stream.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\goggles-stream.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\goggles-stream.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\goggles-stream.exe"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
