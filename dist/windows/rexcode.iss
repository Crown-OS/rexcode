#ifndef AppVersion
  #error AppVersion must be defined (/DAppVersion=x.y.z)
#endif
#ifndef Arch
  #error Arch must be defined (/DArch=x86_64 or /DArch=aarch64)
#endif
#ifndef PackageDir
  #error PackageDir must be defined (/DPackageDir=<staged package directory>)
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef FileVersion
  #define FileVersion AppVersion
#endif

#if Arch == "aarch64"
  #define ArchAllowed "arm64"
#else
  #define ArchAllowed "x64compatible"
#endif

[Setup]
AppId={{AD5DEC34-E254-467B-8F24-8127EBAF4DA6}
AppName=Rexcode
AppVersion={#AppVersion}
AppVerName=Rexcode {#AppVersion}
AppPublisher=Rexcode
AppPublisherURL=https://rexcode.invalid
AppSupportURL=https://github.com/Crown-OS/rexcode/issues
AppUpdatesURL=https://github.com/Crown-OS/rexcode/releases
VersionInfoVersion={#FileVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\Rexcode
DisableProgramGroupPage=yes
DisableDirPage=auto
DisableReadyPage=yes
ArchitecturesAllowed={#ArchAllowed}
ArchitecturesInstallIn64BitMode={#ArchAllowed}
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=rexcode-{#AppVersion}-windows-{#Arch}-setup
SetupIconFile=rexcode.ico
UninstallDisplayIcon={app}\rexcode.exe
UninstallDisplayName=Rexcode
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no
; Inno Setup 6.7+ turns on Windows' RedirectionGuard for Setup, and a
; per-user Setup passes it to the rexcode.exe it opens from the finish page,
; then to the engine and every agent. None of them can then follow a junction
; or symlink the user made, such as skills linked into ~/.claude/skills
; (error 448, "untrusted mount point"), and in-app updates keep it.
RedirectionGuard=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#PackageDir}\rexcode.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\rexcode-update.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PackageDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs
#ifdef Zgx
Source: "{#PackageDir}\beta\*"; DestDir: "{app}\beta"; Flags: ignoreversion recursesubdirs createallsubdirs
#endif

[Icons]
Name: "{autoprograms}\Rexcode"; Filename: "{app}\rexcode.exe"
Name: "{autodesktop}\Rexcode"; Filename: "{app}\rexcode.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\rexcode"; ValueType: string; ValueName: ""; ValueData: "URL:Rexcode"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\rexcode"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\rexcode\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\rexcode.exe"",0"
Root: HKCU; Subkey: "Software\Classes\rexcode\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\rexcode.exe"" ""%1"""

[Run]
Filename: "{app}\rexcode.exe"; Description: "{cm:LaunchProgram,Rexcode}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\rexcode.exe.old"
Type: files; Name: "{app}\.rexcode-update-incoming.exe"
Type: filesandordirs; Name: "{app}\.rexcode-update-*"
Type: files; Name: "{app}\.rexcode-completing.lock"
Type: files; Name: "{app}\rexcode-version"
Type: filesandordirs; Name: "{app}\beta"
