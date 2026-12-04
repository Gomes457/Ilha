#define Target GetEnv("CARGO_TARGET_DIR")
[Setup]
AppName=Ilha
AppVersion=1.2
AppPublisher=Ilha
DefaultDirName={localappdata}\Programs\Ilha
DefaultGroupName=Ilha
PrivilegesRequired=lowest
DisableProgramGroupPage=yes
OutputDir=..\dist
OutputBaseFilename=IlhaSetup
SetupIconFile=..\assets\ilha.ico
UninstallDisplayIcon={app}\ilha.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
RestartApplications=no

[Languages]
Name: "pt"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[Tasks]
Name: "startup"; Description: "Abrir o Ilha junto com o Windows"

[Files]
Source: "{#Target}\release\ilha.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Ilha"; Filename: "{app}\ilha.exe"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Ilha"; ValueData: """{app}\ilha.exe"""; Tasks: startup; Flags: uninsdeletevalue

[Run]
Filename: "{app}\ilha.exe"; Description: "Abrir o Ilha agora"; Flags: nowait postinstall

[UninstallRun]
Filename: "taskkill"; Parameters: "/IM ilha.exe /F"; Flags: runhidden; RunOnceId: "KillIlha"

[Code]
// Only one Ilha runs at a time: close any running copy (from any folder) so the new one opens.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var Code: Integer;
begin
  Exec(ExpandConstant('{sys}	askkill.exe'), '/IM ilha.exe /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Result := '';
end;
