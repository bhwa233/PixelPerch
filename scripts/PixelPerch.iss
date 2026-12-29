#ifndef Version
#error Missing Version
#endif
[Setup]
AppId=bhwa233.PixelPerch
AppName=spark
AppVersion={#Version}
VersionInfoVersion={#Version}
AppPublisher=bhwa233
AppPublisherURL=https://github.com/bhwa233
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
DefaultDirName={localappdata}\Programs\spark
DisableDirPage=no
DisableProgramGroupPage=yes
AppendDefaultDirName=no
SetupIconFile=..\res\pixelperch.ico
UninstallDisplayIcon={app}\spark.exe
OutputDir=..\dist
OutputBaseFilename=spark-Setup
Compression=lzma2/fast
SolidCompression=yes
CloseApplications=no
RestartApplications=no
WizardStyle=modern
#ifdef Smoke
Uninstallable=no
UsePreviousAppDir=no
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "ChineseSimplified.isl"

[Files]
Source: "..\dist\spark\spark.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\spark\spark-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\spark\Pane.Native.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\spark\NativeCapture\ScreenCapture.exe"; DestDir: "{app}\NativeCapture"; Flags: ignoreversion
Source: "..\dist\spark\NativeOcr\*"; DestDir: "{app}\NativeOcr"; Flags: ignoreversion recursesubdirs skipifsourcedoesntexist

#ifndef Smoke
[InstallDelete]
Type: files; Name: "{userprograms}\PixelPerch.lnk"

[Icons]
Name: "{userprograms}\spark"; Filename: "{app}\spark.exe"; Parameters: "--settings"
#endif

[Code]
var
  RestartPending, BackedUp: Boolean;
  Host: String;

function BackupFile(Name: String; Restore: Boolean): Boolean;
var Target, Old: String;
begin
  Target := ExpandConstant('{app}\') + Name;
  Old := ExpandConstant('{tmp}\old-') + ExtractFileName(Name);
  if Restore then Result := not FileExists(Old) or FileCopy(Old, Target, False)
  else Result := not FileExists(Target) or FileCopy(Target, Old, False);
end;

function Bundle(Restore: Boolean): Boolean;
begin
  Result := BackupFile('spark.exe', Restore);
  Result := BackupFile('spark-ui.exe', Restore) and Result;
  Result := BackupFile('Pane.Native.dll', Restore) and Result;
  Result := BackupFile('NativeCapture\ScreenCapture.exe', Restore) and Result;
end;

function StopHost: Boolean;
var
  W: HWND;
  I: Integer;
begin
  Result := True;
#ifndef Smoke
  W := FindWindowByClassName('PixelPerchOverlay');
  if W <> 0 then PostMessage(W, $800B, 0, 0);
  for I := 1 to 300 do begin
    if not CheckForMutexes('Local\PixelPerch.Personal.SingleInstance') then exit;
    Sleep(100);
  end;
  Result := False;
#endif
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not StopHost then begin
    Result := 'Please close spark and retry.';
    exit;
  end;
  Host := ExpandConstant('{app}\spark.exe');
  if not FileExists(Host) then Host := ExpandConstant('{app}\pixelperch.exe');
  RestartPending := FileExists(Host) and
    (ExpandConstant('{param:UPDATE|0}') = '1');
  BackedUp := Bundle(False);
  if not BackedUp then Result := 'Could not back up the installed files.';
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if Step = ssDone then begin
    Host := ExpandConstant('{app}\spark.exe');
    if FileExists(ExpandConstant('{app}\pixelperch.exe')) then
      DeleteFile(ExpandConstant('{app}\pixelperch.exe'));
    BackedUp := False;
    RestartPending := True;
  end;
end;

procedure DeinitializeSetup;
var
  Code: Integer;
begin
  if BackedUp then if not Bundle(True) then Log('Rollback incomplete');
#ifndef Smoke
  if RestartPending then
    Exec(Host, '', ExpandConstant('{app}'), SW_SHOWNORMAL, ewNoWait, Code);
#endif
end;

function InitializeUninstall: Boolean;
begin
  Result := StopHost;
end;

procedure RemoveStartup(Name, FileName: String);
var
  Command, Quoted: String;
begin
  Quoted := '"' + ExpandConstant('{app}\') + FileName + '"';
  if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', Name, Command) then
    if (CompareText(Command, Quoted) = 0) or (CompareText(Command, Quoted + ' --startup') = 0) then
      RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', Name);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usPostUninstall then begin
    RemoveStartup('spark', 'spark.exe');
    RemoveStartup('PixelPerch', 'pixelperch.exe');
  end;
end;
