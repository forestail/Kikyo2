; Built with Inno Setup 6 from the same staging directory as the portable ZIP.
[Setup]
AppId=Kikyo2
AppName=Kikyo2
AppVersion=0.1.3
AppPublisher=forestail
AppPublisherURL=https://github.com/forestail/Kikyo2
DefaultDirName={localappdata}\Programs\Kikyo2
DefaultGroupName=Kikyo2
PrivilegesRequired=lowest
UninstallDisplayIcon={app}\kikyo2.exe
CloseApplications=no
SetupIconFile=..\crates\kikyo\assets\kikyo2.ico
OutputBaseFilename={#SetupName}
OutputDir={#SetupOutput}
Compression=lzma2
SolidCompression=yes

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Kikyo2"; Filename: "{app}\kikyo2.exe"
Name: "{autoprograms}\Kikyo2 settings"; Filename: "{app}\kikyo2.exe"; Parameters: "--settings"
