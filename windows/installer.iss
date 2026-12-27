#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#ifndef MyTag
  #define MyTag "v0.1.0"
#endif
#ifndef BuildDir
  #define BuildDir "..\target\release"
#endif

[Setup]
AppId={{8D6E7B9C-4E12-4A9F-B9A1-2F7D6C8E1A55}
AppName=Agent Token Monitor
AppVersion={#MyAppVersion}
AppPublisher=buaazp
AppPublisherURL=https://github.com/buaazp/agent-token-monitor
AppSupportURL=https://github.com/buaazp/agent-token-monitor/issues
AppUpdatesURL=https://github.com/buaazp/agent-token-monitor/releases
AppMutex=Local\AgentTokenMonitor_SingleInstance_v1
DefaultDirName={localappdata}\Programs\AgentTokenMonitor
DefaultGroupName=Agent Token Monitor
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
OutputDir=..\dist
OutputBaseFilename=AgentTokenMonitor-{#MyTag}-windows-x64-setup
SetupIconFile=app.ico
UninstallDisplayIcon={app}\AgentTokenMonitor.exe
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Launch Agent Token Monitor at Windows sign-in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "{#BuildDir}\AgentTokenMonitor.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\agent-token-monitor.exe"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#BuildDir}\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Agent Token Monitor"; Filename: "{app}\AgentTokenMonitor.exe"; IconFilename: "{app}\AgentTokenMonitor.exe"
Name: "{autodesktop}\Agent Token Monitor"; Filename: "{app}\AgentTokenMonitor.exe"; IconFilename: "{app}\AgentTokenMonitor.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "AgentTokenMonitor"; ValueData: """{app}\AgentTokenMonitor.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\AgentTokenMonitor.exe"; Description: "{cm:LaunchProgram,Agent Token Monitor}"; Flags: nowait postinstall skipifsilent
