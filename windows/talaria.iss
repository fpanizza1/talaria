; Talaria's Windows installer (Inno Setup 6). Built by windows/build.sh, which passes the version:
;   ISCC.exe /DAppVersion=0.3.0 windows\talaria.iss
; Installs per user (no admin prompt) into %LOCALAPPDATA%\Programs\Talaria, with a Start menu entry,
; an optional desktop shortcut and an uninstaller. Settings (%APPDATA%\talaria) are left alone.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
; Never change AppId: it is how a new version finds and upgrades the installed one.
AppId={{DFC72DAA-BBCC-4309-B8ED-25905FFCB6E2}
AppName=Talaria
AppVersion={#AppVersion}
AppVerName=Talaria {#AppVersion}
AppPublisher=Talaria
AppPublisherURL=https://github.com/fpanizza1/talaria
AppSupportURL=https://github.com/fpanizza1/talaria/issues
DefaultDirName={autopf}\Talaria
DefaultGroupName=Talaria
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\LICENSE
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\talaria.exe
UninstallDisplayName=Talaria
OutputDir=..\target\windows
OutputBaseFilename=talaria-{#AppVersion}-windows-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\talaria.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\Talaria"; Filename: "{app}\talaria.exe"
Name: "{autodesktop}\Talaria"; Filename: "{app}\talaria.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\talaria.exe"; Description: "{cm:LaunchProgram,Talaria}"; Flags: nowait postinstall skipifsilent
; An update from the app itself runs this installer silently (src/update.rs): start it again.
Filename: "{app}\talaria.exe"; Flags: nowait; Check: WizardSilent
