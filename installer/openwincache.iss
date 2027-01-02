; OpenWinCache Windows Setup Script (Inno Setup 6)
; Build via: cargo installer  (or: ISCC.exe /DAppVersion=0.2.0-alpha.1 installer\openwincache.iss)
;
; Upgrade / uninstall never blocks the wizard: every wait happens inside a single Exec() of
; openwincache-cli.exe (Inno pumps window messages while Exec waits) behind a marquee progress
; page, instead of Sleep() polling loops that froze the window on "Preparing to install".

#ifndef AppVersion
  #define AppVersion "0.8.0"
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
; Pick the language from the Windows display language; only ask when it matches none of
; [Languages], so English and Portuguese users (and in-app updates) see no extra prompt.
ShowLanguageDialog=auto
; Our own PrepareToInstall closes the UI/tray and stops the service before Restart Manager runs.
; "force" keeps Restart Manager from waiting on (and freezing behind) an app that ignores the
; polite close request; the service itself is never in this list.
CloseApplications=force
CloseApplicationsFilter=openwincache-ui.exe,openwincache-tray.exe,openwincache-cli.exe
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[CustomMessages]
english.StartupGroup=Startup:
brazilianportuguese.StartupGroup=Inicialização:
english.TaskAutostart=Show the OpenWinCache icon in the notification area when I sign in
brazilianportuguese.TaskAutostart=Mostrar o ícone do OpenWinCache na área de notificação quando eu entrar
english.AdditionalIconsGroup=Additional icons:
brazilianportuguese.AdditionalIconsGroup=Ícones adicionais:
english.TaskDesktopIcon=Create a &Desktop shortcut
brazilianportuguese.TaskDesktopIcon=Criar um atalho na &Área de Trabalho
english.LaunchApp=Launch {#AppName}
brazilianportuguese.LaunchApp=Iniciar o {#AppName}
english.PrepareTitle=Preparing OpenWinCache
brazilianportuguese.PrepareTitle=Preparando o OpenWinCache
english.PrepareText=Setup is stopping the running OpenWinCache service so it can be updated.
brazilianportuguese.PrepareText=A instalação está parando o serviço do OpenWinCache em execução para que ele possa ser atualizado.
english.StopServiceTitle=Stopping OpenWinCache service...
brazilianportuguese.StopServiceTitle=Parando o serviço do OpenWinCache...
english.StopServiceDetail=Saving any pending writes and safely disconnecting the cache. This usually takes a few seconds, or longer right after heavy write activity.
brazilianportuguese.StopServiceDetail=Salvando as gravações pendentes e desconectando o cache com segurança. Isso normalmente leva alguns segundos, ou mais logo após atividade intensa de gravação.
english.StopTimedOut=The OpenWinCache service is still saving pending writes to your hard drive. Your data is safe. Close Setup, wait a minute, and run Setup again.
brazilianportuguese.StopTimedOut=O serviço do OpenWinCache ainda está salvando gravações pendentes no seu HD. Seus dados estão seguros. Feche a instalação, aguarde um minuto e execute novamente.
english.StopFailed=Setup could not stop the OpenWinCache service (error %1). Restart your PC and run Setup again. Details are in %2.
brazilianportuguese.StopFailed=A instalação não pôde parar o serviço do OpenWinCache (erro %1). Reinicie o PC e execute a instalação novamente. Detalhes em %2.
english.ServiceDescription=User-mode block-level SSD cache for secondary hard drives.
brazilianportuguese.ServiceDescription=Cache SSD em nível de bloco, em modo usuário, para HDs secundários.
english.DeleteCachePrompt=Do you also want to delete the SSD cache file (cache.owc) after all pending writes are safely flushed to your hard drive?%n%nChoose Yes to free up the SSD space used by the cache, or No to keep it.%n(Your hard drive data is never modified or deleted.)
brazilianportuguese.DeleteCachePrompt=Você também deseja excluir o arquivo de cache SSD (cache.owc) depois que todas as gravações pendentes forem gravadas com segurança no seu HD?%n%nEscolha Sim para liberar o espaço do SSD usado pelo cache, ou Não para mantê-lo.%n(Os dados do seu HD nunca são modificados ou excluídos.)
english.RemoveDataPrompt=Do you also want to remove OpenWinCache configuration files and logs from:%n%1%n%n(Your hard drive data is never modified or deleted.)
brazilianportuguese.RemoveDataPrompt=Você também deseja remover os arquivos de configuração e logs do OpenWinCache de:%n%1%n%n(Os dados do seu HD nunca são modificados ou excluídos.)

[Tasks]
Name: "autostart"; Description: "{cm:TaskAutostart}"; GroupDescription: "{cm:StartupGroup}"
Name: "desktopicon"; Description: "{cm:TaskDesktopIcon}"; GroupDescription: "{cm:AdditionalIconsGroup}"; Flags: unchecked

[Files]
Source: "..\target\release\openwincache-svc.exe";  DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\openwincache-ui.exe";   DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\openwincache-tray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\openwincache-cli.exe";  DestDir: "{app}"; Flags: ignoreversion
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
; As the signed-in user: the UI needs no administrator rights and asks for them per change.
Filename: "{app}\openwincache-ui.exe"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall runasoriginaluser skipifsilent

[Code]
const
  SVC_NAME = '{#ServiceName}';
  RUN_KEY = 'Software\Microsoft\Windows\CurrentVersion\Run';
  APPROVED_KEY = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  { Service DACL: defaults, plus start/stop/query for interactive users so the unelevated tray and
    UI can stop the cache from "Exit" and start it again when the app is opened. }
  SVC_SDDL = 'D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWRPWPLORC;;;IU)(A;;CCLCSWLOCRRC;;;SU)S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)';
  { Generous: a large write-back journal is flushed to the HDD before the service reports STOPPED. }
  STOP_TIMEOUT_SECS = '300';

var
  BusyPage: TOutputProgressWizardPage;
  UpgradeStoppedOffline: Boolean;
  ServiceStartedPostInstall: Boolean;
  ExtractedCliExe: string;

function ScExe(): string;
begin
  Result := ExpandConstant('{sys}\sc.exe');
end;

function RunHidden(const Exe, Params: string; var ExitCode: Integer): Boolean;
begin
  Result := Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, ExitCode);
end;

function ServiceExists(const Name: string): Boolean;
var
  Code: Integer;
begin
  Result := RunHidden(ScExe(), 'query "' + Name + '"', Code) and (Code = 0);
end;

{ The tray and UI hold no state, so closing them is always safe. An open UI must be gone before
  the service is stopped, otherwise it would notice and start the service again. }
procedure CloseDesktopApps(Force: Boolean);
var
  Code: Integer;
  Flags: string;
begin
  if Force then Flags := '/F ' else Flags := '';
  RunHidden(ExpandConstant('{sys}\taskkill.exe'), Flags + '/IM openwincache-tray.exe', Code);
  RunHidden(ExpandConstant('{sys}\taskkill.exe'), '/F /IM openwincache-ui.exe', Code);
end;

{ Make sure nothing restarts the service while we stop it / replace its files:
  no SCM crash-recovery restarts and no automatic start. InstallOrUpdateService restores both. }
procedure PinServiceStopped();
var
  Code: Integer;
begin
  RunHidden(ScExe(), 'failure "' + SVC_NAME + '" reset= 0 actions= ""', Code);
  RunHidden(ScExe(), 'config "' + SVC_NAME + '" start= demand', Code);
end;

{ Runs `openwincache-cli.exe service stop`, which stops the service through the SCM and waits for
  STOPPED (pending writes are flushed by the service's own stop path). When KeepOffline is True
  (in-place upgrade), signals the service to keep the target HDD offline across the brief binary
  swap so the warm persistent cache reloads instantaneously without bouncing the drive Online.
  Exit codes: 0 stopped or not installed, 2 timed out, anything else = error. }
function StopServiceWithCli(const CliExe: string; KeepOffline: Boolean): Integer;
var
  Args: string;
begin
  Args := 'service stop --timeout ' + STOP_TIMEOUT_SECS;
  if KeepOffline then
    Args := Args + ' --keep-offline';
  if not Exec(CliExe, Args, '', SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := -1;
end;

procedure ShowBusy(const Title, Detail: string);
begin
  BusyPage.SetText(Title, Detail);
  BusyPage.SetProgress(0, 0);
  BusyPage.ProgressBar.Style := npbstMarquee;
  BusyPage.Show;
end;

procedure InitializeWizard();
begin
  BusyPage := CreateOutputProgressPage(ExpandConstant('{cm:PrepareTitle}'),
    ExpandConstant('{cm:PrepareText}'));
  { TOutputProgressWizardPage labels default to single-line AutoSize without WordWrap, which
    clips longer messages at the right edge of the wizard. Enable wrapping with DPI-scaled height. }
  BusyPage.Msg1Label.AutoSize := False;
  BusyPage.Msg1Label.WordWrap := True;
  BusyPage.Msg1Label.Width := BusyPage.SurfaceWidth;
  BusyPage.Msg1Label.Height := ScaleY(22);
  BusyPage.Msg2Label.AutoSize := False;
  BusyPage.Msg2Label.WordWrap := True;
  BusyPage.Msg2Label.Width := BusyPage.SurfaceWidth;
  BusyPage.Msg2Label.Top := BusyPage.Msg1Label.Top + BusyPage.Msg1Label.Height + ScaleY(4);
  BusyPage.Msg2Label.Height := ScaleY(54);
  BusyPage.ProgressBar.Top := BusyPage.Msg2Label.Top + BusyPage.Msg2Label.Height + ScaleY(12);
end;

{ Runs right before files are copied: closes the tray/UI and cleanly stops any older OpenWinCache
  service for an in-place upgrade, keeping %ProgramData%\OpenWinCache\config.json and the cache
  file so caching resumes automatically after the upgrade. }
function PrepareToInstall(var NeedsRestart: Boolean): string;
var
  Code: Integer;
  CliExe: string;
begin
  Result := '';
  CloseDesktopApps(False);
  if not ServiceExists(SVC_NAME) then
  begin
    CloseDesktopApps(True);
    Exit;
  end;

  ShowBusy(ExpandConstant('{cm:StopServiceTitle}'),
    ExpandConstant('{cm:StopServiceDetail}'));
  try
    PinServiceStopped();
    ExtractTemporaryFile('openwincache-cli.exe');
    CliExe := ExpandConstant('{tmp}\openwincache-cli.exe');
    ExtractedCliExe := CliExe;
    UpgradeStoppedOffline := True;
    Code := StopServiceWithCli(CliExe, True);
    CloseDesktopApps(True);
    if Code = 2 then
      Result := ExpandConstant('{cm:StopTimedOut}')
    else if Code <> 0 then
      Result := ExpandConstant('{cm:StopFailed,' + IntToStr(Code) + ',' +
                ExpandConstant('{commonappdata}\OpenWinCache\logs') + '}');
  finally
    BusyPage.Hide;
  end;
end;

procedure InstallOrUpdateService();
var
  SvcExe, BinPath: string;
  Code: Integer;
begin
  SvcExe := ExpandConstant('{app}\openwincache-svc.exe');
  // Escape inner quotes for sc.exe command-line parsing when the install path contains spaces.
  BinPath := '\"' + SvcExe + '\" --service';

  { Ensure Windows iSCSI Initiator starts automatically with Windows. }
  RunHidden(ScExe(), 'config MSiSCSI start= auto', Code);
  RunHidden(ScExe(), 'start MSiSCSI', Code);

  if ServiceExists(SVC_NAME) then
    RunHidden(ScExe(),
      'config "' + SVC_NAME + '" binPath= "' + BinPath + '" start= auto depend= MSiSCSI DisplayName= "OpenWinCache Block Cache Service"',
      Code)
  else
    RunHidden(ScExe(),
      'create "' + SVC_NAME + '" binPath= "' + BinPath + '" start= auto depend= MSiSCSI DisplayName= "OpenWinCache Block Cache Service"',
      Code);

  RunHidden(ScExe(), 'description "' + SVC_NAME + '" "' + ExpandConstant('{cm:ServiceDescription}') + '"', Code);
  { Restart automatically if the service crashes or is ended from Task Manager. }
  RunHidden(ScExe(), 'failure "' + SVC_NAME + '" reset= 86400 actions= restart/2000/restart/5000/restart/10000', Code);
  { Give a Windows shutdown enough time to save the cache (only an upper limit, see svcctl.rs). }
  RunHidden(ExpandConstant('{app}\openwincache-cli.exe'), 'service configure', Code);
  RunHidden(ScExe(), 'sdset "' + SVC_NAME + '" "' + SVC_SDDL + '"', Code);
  { Returns once the service process is up; startup itself continues in the background. }
  RunHidden(ScExe(), 'start "' + SVC_NAME + '"', Code);
  ServiceStartedPostInstall := True;
end;

{ Safety net: if an in-place upgrade stopped the service with --keep-offline and then failed or
  aborted before post-install restarted it, restart the service (or restore the HDD Online) so
  the user's drive is never left stranded offline. }
procedure DeinitializeSetup();
var
  Code: Integer;
begin
  if UpgradeStoppedOffline and (not ServiceStartedPostInstall) then
  begin
    if ServiceExists(SVC_NAME) then
    begin
      RunHidden(ScExe(), 'config "' + SVC_NAME + '" start= auto', Code);
      RunHidden(ScExe(), 'failure "' + SVC_NAME + '" reset= 86400 actions= restart/2000/restart/5000/restart/10000', Code);
      RunHidden(ScExe(), 'start "' + SVC_NAME + '"', Code);
      if Code = 0 then
        Exit;
    end;
    if (ExtractedCliExe <> '') and FileExists(ExtractedCliExe) then
      RunHidden(ExtractedCliExe, 'recover --from-config --confirm-physical-disk', Code);
  end;
end;

{ The tray runs as the signed-in (unelevated) user and owns the per-user autostart setting. }
procedure StartTrayAsUser();
var
  TrayExe: string;
  Code: Integer;
begin
  TrayExe := ExpandConstant('{app}\openwincache-tray.exe');
  if WizardIsTaskSelected('autostart') then
    ExecAsOriginalUser(TrayExe, '--set-autostart on', '', SW_HIDE, ewWaitUntilTerminated, Code)
  else
    ExecAsOriginalUser(TrayExe, '--set-autostart off', '', SW_HIDE, ewWaitUntilTerminated, Code);
  ExecAsOriginalUser(TrayExe, '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    InstallOrUpdateService();
    StartTrayAsUser();
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  CliExe, DataDir, DeactArgs: string;
  Code: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    CliExe := ExpandConstant('{app}\openwincache-cli.exe');
    CloseDesktopApps(True);

    if ServiceExists(SVC_NAME) then
    begin
      PinServiceStopped();

      { 1. Gracefully deactivate caching (flushes dirty writes, detaches MSiSCSI, brings HDD Online). }
      if FileExists(CliExe) then
      begin
        DeactArgs := 'deactivate';
        if (not UninstallSilent) and FileExists(ExpandConstant('{commonappdata}\OpenWinCache\config.json')) then
        begin
          if MsgBox(
            ExpandConstant('{cm:DeleteCachePrompt}'),
            mbConfirmation, MB_YESNO or MB_DEFBUTTON1
          ) = IDYES then
            DeactArgs := 'deactivate --delete-cache';
        end;
        RunHidden(CliExe, DeactArgs, Code);
      end;

      { 2. Stop the service cleanly and wait until STOPPED before removing it. }
      if FileExists(CliExe) then
        StopServiceWithCli(CliExe, False)
      else
        RunHidden(ScExe(), 'stop "' + SVC_NAME + '"', Code);
      RunHidden(ScExe(), 'delete "' + SVC_NAME + '"', Code);

      { 3. Safety net: bring any offline configured HDD back Online if the service had stopped earlier
           (refuses automatically if unflushed Write-Back journal records remain). }
      if FileExists(CliExe) then
        RunHidden(CliExe, 'recover --from-config --confirm-physical-disk', Code);
    end;

    { 4. Remove the OpenWinCache-owned KM-TEST loopback adapter (never touches any other NIC). }
    if FileExists(CliExe) then
      RunHidden(CliExe, 'service remove-loopback', Code);

    { 5. Remove the tray's per-user autostart entry (written by the tray for the signed-in user). }
    RegDeleteValue(HKEY_CURRENT_USER, RUN_KEY, 'OpenWinCache');
    RegDeleteValue(HKEY_CURRENT_USER, APPROVED_KEY, 'OpenWinCache');
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{commonappdata}\OpenWinCache');
    if DirExists(DataDir) and (not UninstallSilent) then
    begin
      if MsgBox(
        ExpandConstant('{cm:RemoveDataPrompt,' + DataDir + '}'),
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2
      ) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
