; Inno Setup 6 — Recast za Windows.
; Pravi ga CI (.github/workflows/windows.yml); ručno:
;   iscc /DAppVersion=0.1.0 /DStageDir=<folder sa recast.exe i bin\> /DOutputDir=<izlaz> recast.iss
; StageDir: recast.exe, bin\ (ffmpeg, ffprobe, dovi_tool i
; DLL-ovi FFmpeg-a — app ih prvo traži tu) i licenses\.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef BuildTag
  #define BuildTag AppVersion
#endif
#ifndef StageDir
  #define StageDir "..\stage"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
AppId={{8C8F2167-3272-464F-9705-618598E9743B}
AppName=Recast
AppVersion={#AppVersion}
AppVerName=Recast {#AppVersion}
VersionInfoVersion={#AppVersion}
AppPublisherURL=https://github.com/m110s/Recast
AppSupportURL=https://github.com/m110s/Recast/issues
DefaultDirName={autopf}\Recast
DisableProgramGroupPage=yes
; Bez administratora (LocalAppData\Programs); dijalog nudi i instalaciju za sve korisnike
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
SetupIconFile=..\assets\recast.ico
UninstallDisplayIcon={app}\recast.exe
UninstallDisplayName=Recast
OutputDir={#OutputDir}
OutputBaseFilename=Recast-{#BuildTag}-setup
Compression=lzma2/ultra64
SolidCompression=yes
; ISCC je 32-bitni: ultra64 u njegovom procesu javi "Out of memory" — kompresija u
; zasebnom (na 64-bitnom Windows-u 64-bitnom) procesu
LZMAUseSeparateProcess=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Recast"; Filename: "{app}\recast.exe"
Name: "{autodesktop}\Recast"; Filename: "{app}\recast.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\recast.exe"; Description: "{cm:LaunchProgram,Recast}"; Flags: nowait postinstall skipifsilent
