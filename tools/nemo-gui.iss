; Inno Setup 6 script for the Windows installer of the graphical interface,
; nemo-gui-x86_64-pc-windows-msvc-setup.exe (docs/spec/gui.md, «Instalador de
; Windows»). tools/package-windows-gui.ps1 compiles it with ISCC and passes:
;
;   AppVersion      the nemo-gui version, for example 0.8.0 or 0.8.0-rc.1
;   NumericVersion  the same version without a pre-release suffix (0.8.0),
;                   because the file version resource only takes numbers
;   StageDir        a folder with nemo-gui.exe and the Visual C++ runtime DLLs
;   OutputDir       where the installer is written
;
; It installs per user, without administrator rights, into
; %LOCALAPPDATA%\Programs\Nemo. Uninstalling removes only the installed files:
; preferences (%APPDATA%\nemo) and models (%LOCALAPPDATA%\nemo\models) stay.

#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef NumericVersion
  #error NumericVersion is required
#endif
#ifndef StageDir
  #error StageDir is required
#endif
#ifndef OutputDir
  #error OutputDir is required
#endif

[Setup]
; Fixed forever: a new version installs over the previous one and keeps a
; single entry in Installed apps.
AppId={{901638BD-E025-49DC-93C4-0AD7CCF2A6E4}
AppName=Nemo
AppVersion={#AppVersion}
AppVerName=Nemo {#AppVersion}
AppPublisher=Nemo
AppPublisherURL=https://github.com/xavi1312/nemo-app
AppSupportURL=https://github.com/xavi1312/nemo-app/issues
AppUpdatesURL=https://github.com/xavi1312/nemo-app/releases
VersionInfoVersion={#NumericVersion}
VersionInfoProductName=Nemo
VersionInfoDescription=Nemo installer
PrivilegesRequired=lowest
DefaultDirName={autopf}\Nemo
DefaultGroupName=Nemo
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
SetupIconFile={#SourcePath}..\crates\gui\assets\nemo.ico
UninstallDisplayIcon={app}\nemo-gui.exe
UninstallDisplayName=Nemo
CloseApplications=yes
Compression=lzma2/max
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=nemo-gui-x86_64-pc-windows-msvc-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "catalan"; MessagesFile: "compiler:Languages\Catalan.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{group}\Nemo"; Filename: "{app}\nemo-gui.exe"
Name: "{autodesktop}\Nemo"; Filename: "{app}\nemo-gui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\nemo-gui.exe"; Description: "{cm:LaunchProgram,Nemo}"; Flags: nowait postinstall skipifsilent
