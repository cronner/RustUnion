; Inno Setup script for the RustUnion Windows installer.
; Build from the repository root with ISCC.exe (Inno Setup 6.3 or newer):
;   ISCC.exe installer\rustunion.iss
; The script expects target\release\rustunion.exe to be built already and writes
; dist\rustunion-<version>-windows-x64-setup.exe.

#define AppName "RustUnion"
#define AppVersion "2026.12.5"
#define AppPublisher "Cronner"
#define AppURL "https://github.com/cronner/RustUnion"
#define AppExeName "rustunion.exe"

[Setup]
AppId={{C4F7F52A-A9E5-44CE-98B0-FBCA8247FC20}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}/issues
AppUpdatesURL={#AppURL}/releases
VersionInfoVersion={#AppVersion}.0
VersionInfoCompany={#AppPublisher}
VersionInfoDescription={#AppName} installer
VersionInfoProductName={#AppName}
VersionInfoProductVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=rustunion-{#AppVersion}-windows-x64-setup
SetupIconFile=..\assets\rustunion.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName} {#AppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
LicenseFile=..\LICENSE
UsePreviousAppDir=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start RustUnion with Windows in the notification area (same pairing code)"; GroupDescription: "Startup:"; Flags: unchecked
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\rustunion.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\guide.md"; DestDir: "{app}\docs"; Flags: ignoreversion
Source: "..\docs\desk-two-pc-test.md"; DestDir: "{app}\docs"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Registry]
; The same Run value and tray command that the app's Start with Windows switch uses.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "RustUnionHost"; ValueData: """{app}\{#AppExeName}"" --tray"; Tasks: autostart
; Clear a previous Task Manager disable choice so the login entry runs.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueType: none; ValueName: "RustUnionHost"; Tasks: autostart

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: dirifempty; Name: "{app}\docs"
Type: dirifempty; Name: "{app}"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedRunKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunValueName = 'RustUnionHost';

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
  Prefix: String;
  Tail: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    // Remove the login entry only when it still points at this installed copy, in either
    // the tray form ("<exe>" --tray) or the older hidden-host form ("<exe>" host ...).
    // An entry for another copy (for example a portable exe elsewhere) is left alone.
    Prefix := '"' + ExpandConstant('{app}\rustunion.exe') + '"';
    if RegQueryStringValue(HKCU, RunKey, RunValueName, Command) and
       (CompareText(Copy(Command, 1, Length(Prefix)), Prefix) = 0) then
    begin
      Tail := Copy(Command, Length(Prefix) + 1, MaxInt);
      if (CompareText(Tail, ' --tray') = 0) or
         (CompareText(Tail, ' host') = 0) or
         (CompareText(Copy(Tail, 1, 6), ' host ') = 0) then
      begin
        RegDeleteValue(HKCU, RunKey, RunValueName);
        RegDeleteValue(HKCU, ApprovedRunKey, RunValueName);
      end;
    end;
  end;
end;
