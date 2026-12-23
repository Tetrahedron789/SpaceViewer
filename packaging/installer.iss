; Compiled by packaging/package.ps1, which defines Version, Arch, Stage and Terms.
#if Arch == "arm64"
  #define Allowed "arm64"
#else
  #define Allowed "x64compatible"
#endif

[Setup]
AppId={{6F0C7C1E-3B0B-4F0B-9B57-2C7E5D8A4E11}
AppName=SpaceViewer
AppVersion={#Version}
AppVerName=SpaceViewer {#Version}
AppPublisher=SpaceViewer
AppPublisherURL=https://github.com/Tetrahedron789/SpaceViewer
DefaultDirName={autopf}\SpaceViewer
DefaultGroupName=SpaceViewer
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed={#Allowed}
ArchitecturesInstallIn64BitMode={#Allowed}
MinVersion=10.0.17763
SetupIconFile=..\crates\app\assets\icon.ico
UninstallDisplayIcon={app}\SpaceViewer.exe
OutputBaseFilename=SpaceViewer-{#Version}-{#Arch}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
AppMutex=SpaceViewer-6F0C7C1E
LicenseFile={#Terms}

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "explorer"; Description: "Add ""Open in SpaceViewer"" to the menu of folders and drives"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\SpaceViewer"; Filename: "{app}\SpaceViewer.exe"
Name: "{autodesktop}\SpaceViewer"; Filename: "{app}\SpaceViewer.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\Directory\shell\SpaceViewer"; ValueType: string; ValueData: "Open in SpaceViewer"; Tasks: explorer; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Directory\shell\SpaceViewer"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\SpaceViewer.exe"; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Directory\shell\SpaceViewer\command"; ValueType: string; ValueData: """{app}\SpaceViewer.exe"" ""%1"""; Tasks: explorer
Root: HKA; Subkey: "Software\Classes\Drive\shell\SpaceViewer"; ValueType: string; ValueData: "Open in SpaceViewer"; Tasks: explorer; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Drive\shell\SpaceViewer"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\SpaceViewer.exe"; Tasks: explorer
; A trailing backslash would escape the closing quote, so the drive is passed as "C:\."
Root: HKA; Subkey: "Software\Classes\Drive\shell\SpaceViewer\command"; ValueType: string; ValueData: """{app}\SpaceViewer.exe"" ""%1."""; Tasks: explorer
; Clearing the task in a later setup takes the entries away again.
Root: HKA; Subkey: "Software\Classes\Directory\shell\SpaceViewer"; ValueType: none; Flags: deletekey; Tasks: not explorer
Root: HKA; Subkey: "Software\Classes\Drive\shell\SpaceViewer"; ValueType: none; Flags: deletekey; Tasks: not explorer

[Run]
Filename: "{app}\SpaceViewer.exe"; Description: "Start SpaceViewer"; Flags: nowait postinstall skipifsilent
; An update that the application started opens it again.
Filename: "{app}\SpaceViewer.exe"; Flags: nowait runasoriginaluser; Check: Relaunch

[Code]
function Relaunch: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;
