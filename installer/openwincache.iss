; OpenWinCache Windows Setup Script (Inno Setup 6)
; Build via: cargo installer  (or: ISCC.exe /DAppVersion=0.1.0-beta.1 installer\openwincache.iss)

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

#define AppName "OpenWinCache"
#define AppPublisher "OpenWinCache"
#define AppURL "https://github.com/openwincache/openwincache"
#define ServiceName "OpenWinCache"

[Setup]
; Fixed AppId enables seamless in-place upgrades across future versions. NEVER change this GUID!
AppId={{8F3D2A1C-4B6E-49C1-A2D7-9E5C1B0F4A82}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
UsePreviousAppDir=yes
UsePreviousGroup=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
LicenseFile=..\LICENSE
SetupIconFile=..\crates\ui\assets\openwincache.ico
UninstallDisplayIcon={app}\openwincache-ui.exe
UninstallDisplayName={#AppName}
OutputDir=..\target\installer
OutputBaseFilename=OpenWinCache-{#AppVersion}-x64-Setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes
CloseApplications=yes
CloseApplicationsFilter=openwincache-ui.exe
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &Desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\target\release\openwincache-svc.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\openwincache-ui.exe";  DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\openwincache-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE";                              DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md";                            DestDir: "{app}"; Flags: ignoreversion

[Dirs]
Name: "{commonappdata}\OpenWinCache"
Name: "{commonappdata}\OpenWinCache\logs"

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\openwincache-ui.exe"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\openwincache-ui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\openwincache-ui.exe"; Description: "Launch {#AppName} Setup Wizard"; Flags: nowait postinstall runascurrentuser skipifsilent

[Code]
const
  SVC_NAME = '{#ServiceName}';

function RunHidden(const Exe, Params: string; var ExitCode: Integer): Boolean;
begin
  Result := Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, ExitCode);
end;

function ServiceExists(const Name: string): Boolean;
var
  Code: Integer;
begin
  Result := RunHidden(ExpandConstant('{sys}\sc.exe'), 'query "' + Name + '"', Code) and (Code = 0);
end;

function IsServiceStopped(const Name: string): Boolean;
var
  TmpFile, Cmd: string;
  Content: AnsiString;
  Code: Integer;
begin
  Result := False;
  if not ServiceExists(Name) then
  begin
    Result := True;
    Exit;
  end;
  TmpFile := ExpandConstant('{tmp}\owc_sc_query.txt');
  Cmd := '/C sc.exe query "' + Name + '" > "' + TmpFile + '" 2>&1';
  if RunHidden(ExpandConstant('{cmd}'), Cmd, Code) then
  begin
    if LoadStringFromFile(TmpFile, Content) then
      Result := Pos('STOPPED', UpperCase(string(Content))) > 0;
    DeleteFile(TmpFile);
  end;
end;

{ Gracefully stops the service and polls until STOPPED (up to TimeoutSecs).
  Never force-kills so pending Write-Back journal data always flushes cleanly. }
function StopServiceGracefully(const Name: string; TimeoutSecs: Integer): Boolean;
var
  Code, ElapsedMs: Integer;
begin
  if not ServiceExists(Name) then
  begin
    Result := True;
    Exit;
  end;
  if IsServiceStopped(Name) then
  begin
    Result := True;
    Exit;
  end;
  RunHidden(ExpandConstant('{sys}\sc.exe'), 'stop "' + Name + '"', Code);
  ElapsedMs := 0;
  while ElapsedMs < (TimeoutSecs * 1000) do
  begin
    if IsServiceStopped(Name) then
    begin
      Result := True;
      Exit;
    end;
    Sleep(500);
    ElapsedMs := ElapsedMs + 500;
  end;
  Result := IsServiceStopped(Name);
end;

{ Runs right before files are copied: cleanly stops any older OpenWinCache service for in-place upgrade
  while preserving %ProgramData%\OpenWinCache\config.json and the user's cache file. }
function PrepareToInstall(var NeedsRestart: Boolean): string;
begin
  Result := '';
  if ServiceExists(SVC_NAME) then
  begin
    WizardForm.StatusLabel.Caption := 'Stopping existing OpenWinCache service and flushing pending writes...';
    if not StopServiceGracefully(SVC_NAME, 120) then
    begin
      Result := 'The existing OpenWinCache service did not stop cleanly within 2 minutes. ' +
                'Please close any programs using your cached drive, stop caching in OpenWinCache, and run setup again.';
    end;
  end;
end;

procedure InstallOrUpdateService();
var
  ScExe, SvcExe, BinPath: string;
  Code: Integer;
begin
  ScExe := ExpandConstant('{sys}\sc.exe');
  SvcExe := ExpandConstant('{app}\openwincache-svc.exe');
  // Escape inner quotes for sc.exe command-line parsing when the install path contains spaces.
  BinPath := '\"' + SvcExe + '\" --service';

  { Ensure Windows iSCSI Initiator starts automatically with Windows. }
  RunHidden(ScExe, 'config MSiSCSI start= auto', Code);
  RunHidden(ScExe, 'start MSiSCSI', Code);

  if ServiceExists(SVC_NAME) then
  begin
    RunHidden(
      ScExe,
      'config "' + SVC_NAME + '" binPath= "' + BinPath + '" start= auto depend= MSiSCSI DisplayName= "OpenWinCache Block Cache Service"',
      Code
    );
  end
  else
  begin
    RunHidden(
      ScExe,
      'create "' + SVC_NAME + '" binPath= "' + BinPath + '" start= auto depend= MSiSCSI DisplayName= "OpenWinCache Block Cache Service"',
      Code
    );
  end;

  RunHidden(ScExe, 'description "' + SVC_NAME + '" "User-mode block-level SSD cache for secondary hard drives."', Code);
  RunHidden(ScExe, 'failure "' + SVC_NAME + '" reset= 86400 actions= restart/2000/restart/5000/restart/10000', Code);
  RunHidden(ScExe, 'start "' + SVC_NAME + '"', Code);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    InstallOrUpdateService();
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  ScExe, CliExe, DataDir, DeactArgs: string;
  Code: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    ScExe := ExpandConstant('{sys}\sc.exe');
    CliExe := ExpandConstant('{app}\openwincache-cli.exe');

    { 1. Gracefully deactivate caching (flushes dirty writes, detaches MSiSCSI, brings HDD Online). }
    if FileExists(CliExe) then
    begin
      DeactArgs := 'deactivate';
      if (not UninstallSilent) and FileExists(ExpandConstant('{commonappdata}\OpenWinCache\config.json')) then
      begin
        if MsgBox(
          'Do you also want to delete the SSD cache file (cache.owc) after all pending writes are safely flushed to your hard drive?' + #13#10#13#10 +
          'Choose Yes to free up the SSD space used by the cache, or No to keep it.' + #13#10 +
          '(Your hard drive data is never modified or deleted.)',
          mbConfirmation, MB_YESNO or MB_DEFBUTTON1
        ) = IDYES then
          DeactArgs := 'deactivate --delete-cache';
      end;
      RunHidden(CliExe, DeactArgs, Code);
    end;

    { 2. Stop the service cleanly and wait until STOPPED before removing it. }
    StopServiceGracefully(SVC_NAME, 120);
    if ServiceExists(SVC_NAME) then
      RunHidden(ScExe, 'delete "' + SVC_NAME + '"', Code);

    { 3. Safety net: bring any offline configured HDD back Online if the service had stopped earlier
         (refuses automatically if unflushed Write-Back journal records remain). }
    if FileExists(CliExe) then
      RunHidden(CliExe, 'recover --from-config --confirm-physical-disk', Code);
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{commonappdata}\OpenWinCache');
    if DirExists(DataDir) and (not UninstallSilent) then
    begin
      if MsgBox(
        'Do you also want to remove OpenWinCache configuration files and logs from:' + #13#10 +
        DataDir + #13#10#13#10 +
        '(Your hard drive data is never modified or deleted.)',
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2
      ) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
