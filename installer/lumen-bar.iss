; LumenBar Windows 11 Installer (Inno Setup 6)
; Features:
; - Per-user install by default (no UAC prompt required; optional all-users dialog)
; - Seamless config & lyrics cache preservation (%APPDATA%\LumenBar)
; - Automatic migration from portable/dev builds (stops old process, migrates portable config, repoints HKCU Run autostart)
; - Clean uninstall with optional user-data retention

#ifndef MyAppVersion
  #define MyAppVersion "0.4.0"
#endif

#define MyAppName "LumenBar"
#define MyAppPublisher "kong-shou"
#define MyAppURL "https://github.com/kong-shou/lumen-bar"
#define MyAppExeName "lumen-bar.exe"
#define RunRegKey "Software\Microsoft\Windows\CurrentVersion\Run"
#define RunRegValue "LumenBar"

[Setup]
AppId={{7E8B4B2A-6C9F-4D3E-9A51-2B4C6D8E1F09}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
LicenseFile=..\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=LumenBar-Setup-{#MyAppVersion}-x64
SetupIconFile=..\assets\lumen-bar.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
DisableWelcomePage=no
DisableDirPage=no
DisableProgramGroupPage=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "开机自动启动 LumenBar / Start LumenBar automatically with Windows"
Name: "desktopicon"; Description: "创建桌面快捷方式 / Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.en.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Comment: "Windows 11 Taskbar Optical Audio Spectrum & Media Strip"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon; Comment: "Windows 11 Taskbar Optical Audio Spectrum & Media Strip"

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "立即启动 LumenBar / Launch LumenBar now"; Flags: nowait postinstall skipifsilent

[Code]
const
  UninstallRegKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{7E8B4B2A-6C9F-4D3E-9A51-2B4C6D8E1F09}_is1';

var
  PrevRunExePath: string;
  PrevInstallDir: string;
  HadPrevAutostart: Boolean;
  HasAppDataConfig: Boolean;
  ConfigHadAutostart: Boolean;
  PortableConfigSource: string;

function IsChineseUI(): Boolean;
begin
  Result := (GetUILanguage() and $3FF) = $04;
end;

function StripSurroundingQuotes(const S: string): string;
var
  T: string;
begin
  T := Trim(S);
  if (Length(T) >= 2) and (T[1] = '"') and (T[Length(T)] = '"') then
    Result := Copy(T, 2, Length(T) - 2)
  else
    Result := T;
end;

function JsonHasAutoStartTrue(const FilePath: string): Boolean;
var
  Raw: AnsiString;
  TextLower: string;
begin
  Result := False;
  if not FileExists(FilePath) then
    Exit;
  if LoadStringFromFile(FilePath, Raw) then
  begin
    TextLower := Lowercase(String(Raw));
    Result := (Pos('"auto_start": true', TextLower) > 0) or
              (Pos('"auto_start":true', TextLower) > 0);
  end;
end;

function GetAppDataDir(): string;
begin
  Result := ExpandConstant('{userappdata}\LumenBar');
end;

function GetAppDataConfigPath(): string;
begin
  Result := GetAppDataDir() + '\config.json';
end;

procedure StopRunningLumenBar();
var
  ResultCode: Integer;
begin
  Exec(
    ExpandConstant('{sys}\taskkill.exe'),
    '/IM {#MyAppExeName} /T /F',
    '',
    SW_HIDE,
    ewWaitUntilTerminated,
    ResultCode
  );
  Sleep(350);
end;

procedure DetectExistingEnvironment();
var
  RawRunVal: string;
  AppDataCfg: string;
  CandidatePortable: string;
  PrevDir: string;
begin
  PrevRunExePath := '';
  PrevInstallDir := '';
  HadPrevAutostart := False;
  HasAppDataConfig := False;
  ConfigHadAutostart := False;
  PortableConfigSource := '';

  if not RegQueryStringValue(HKEY_CURRENT_USER, UninstallRegKey, 'InstallLocation', PrevInstallDir) then
    RegQueryStringValue(HKEY_LOCAL_MACHINE, UninstallRegKey, 'InstallLocation', PrevInstallDir);
  PrevInstallDir := RemoveBackslashUnlessRoot(Trim(PrevInstallDir));

  if RegQueryStringValue(HKEY_CURRENT_USER, '{#RunRegKey}', '{#RunRegValue}', RawRunVal) then
  begin
    PrevRunExePath := StripSurroundingQuotes(RawRunVal);
    HadPrevAutostart := PrevRunExePath <> '';
  end;

  AppDataCfg := GetAppDataConfigPath();
  HasAppDataConfig := FileExists(AppDataCfg);
  if HasAppDataConfig then
    ConfigHadAutostart := JsonHasAutoStartTrue(AppDataCfg)
  else
  begin
    { Check legacy portable config next to previous autostart binary }
    if PrevRunExePath <> '' then
    begin
      PrevDir := ExtractFileDir(PrevRunExePath);
      CandidatePortable := AddBackslash(PrevDir) + 'lumen-bar-config.json';
      if FileExists(CandidatePortable) then
      begin
        PortableConfigSource := CandidatePortable;
        ConfigHadAutostart := JsonHasAutoStartTrue(CandidatePortable);
      end;
    end;

    { Also check portable config placed beside the installer }
    if PortableConfigSource = '' then
    begin
      CandidatePortable := ExpandConstant('{src}\lumen-bar-config.json');
      if FileExists(CandidatePortable) then
      begin
        PortableConfigSource := CandidatePortable;
        ConfigHadAutostart := JsonHasAutoStartTrue(CandidatePortable);
      end;
    end;
  end;
end;

function InitializeSetup(): Boolean;
begin
  DetectExistingEnvironment();
  Result := True;
end;

procedure InitializeWizard();
begin
  { Preserve existing user autostart preference automatically (task index 0 = autostart) }
  if WizardForm.TasksList.Items.Count > 0 then
  begin
    if HasAppDataConfig or (PortableConfigSource <> '') or HadPrevAutostart then
      WizardForm.TasksList.Checked[0] := HadPrevAutostart or ConfigHadAutostart
    else
      WizardForm.TasksList.Checked[0] := True;
  end;
end;

function UpdateReadyMemo(
  Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo,
  MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: string
): string;
var
  S: string;
  MigrationInfo: string;
  TargetExe: string;
begin
  S := '';
  if MemoDirInfo <> '' then
    S := S + MemoDirInfo + NewLine + NewLine;
  if MemoTasksInfo <> '' then
    S := S + MemoTasksInfo + NewLine + NewLine;

  TargetExe := ExpandConstant('{app}\{#MyAppExeName}');
  MigrationInfo := '';

  if HasAppDataConfig then
  begin
    if IsChineseUI() then
      MigrationInfo := MigrationInfo + Space + '• 已检测到现有配置与歌词缓存 (%APPDATA%\LumenBar)，将原样无损保留' + NewLine
    else
      MigrationInfo := MigrationInfo + Space + '- Existing config & lyrics cache (%APPDATA%\LumenBar) will be preserved intact' + NewLine;
  end
  else if PortableConfigSource <> '' then
  begin
    if IsChineseUI() then
      MigrationInfo := MigrationInfo + Space + '• 将自动迁移便携配置文件到 %APPDATA%\LumenBar\config.json' + NewLine
    else
      MigrationInfo := MigrationInfo + Space + '- Portable config will be migrated to %APPDATA%\LumenBar\config.json' + NewLine;
  end;

  if HadPrevAutostart and (CompareText(PrevRunExePath, TargetExe) <> 0) then
  begin
    if IsChineseUI() then
      MigrationInfo := MigrationInfo + Space + '• 开机自启路径将从旧位置自动迁移至新安装目录' + NewLine
    else
      MigrationInfo := MigrationInfo + Space + '- Startup registry entry will be migrated from previous location to new install path' + NewLine;
  end;

  if MigrationInfo <> '' then
  begin
    if IsChineseUI() then
      S := S + '配置无缝迁移:' + NewLine + MigrationInfo
    else
      S := S + 'Seamless Configuration Migration:' + NewLine + MigrationInfo;
  end;

  Result := S;
end;

function PrepareToInstall(var NeedsRestart: Boolean): string;
begin
  StopRunningLumenBar();
  Result := '';
end;

procedure CleanupMovedInstallDir(const NewDir: string);
var
  OldDir: string;
begin
  OldDir := RemoveBackslashUnlessRoot(Trim(PrevInstallDir));
  if (OldDir = '') or (CompareText(OldDir, RemoveBackslashUnlessRoot(Trim(NewDir))) = 0) then
    Exit;
  if not DirExists(OldDir) then
    Exit;

  { Safely delete only LumenBar's own files if the user moved to a different custom directory }
  DeleteFile(AddBackslash(OldDir) + '{#MyAppExeName}');
  DeleteFile(AddBackslash(OldDir) + 'README.md');
  DeleteFile(AddBackslash(OldDir) + 'README.en.md');
  DeleteFile(AddBackslash(OldDir) + 'CHANGELOG.md');
  DeleteFile(AddBackslash(OldDir) + 'LICENSE');
  DeleteFile(AddBackslash(OldDir) + 'unins000.exe');
  DeleteFile(AddBackslash(OldDir) + 'unins000.dat');
  RemoveDir(OldDir);
end;

procedure MigrateConfigAndAutostart();
var
  AppDataDir: string;
  AppDataCfg: string;
  InstalledDir: string;
  InstalledExe: string;
begin
  AppDataDir := GetAppDataDir();
  AppDataCfg := GetAppDataConfigPath();
  InstalledDir := ExpandConstant('{app}');
  InstalledExe := AddBackslash(InstalledDir) + '{#MyAppExeName}';

  ForceDirectories(AppDataDir);

  { 1. Migrate legacy portable config if %APPDATA%\LumenBar\config.json does not exist yet }
  if (not FileExists(AppDataCfg)) and (PortableConfigSource <> '') and FileExists(PortableConfigSource) then
    CopyFile(PortableConfigSource, AppDataCfg, False);

  { 2. Migrate / apply HKCU Run autostart entry to the newly installed executable }
  if WizardIsTaskSelected('autostart') then
  begin
    RegWriteStringValue(
      HKEY_CURRENT_USER,
      '{#RunRegKey}',
      '{#RunRegValue}',
      '"' + InstalledExe + '"'
    );
  end
  else if HadPrevAutostart then
  begin
    { User explicitly opted out of autostart -> remove stale old-path Run entry }
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunRegKey}', '{#RunRegValue}');
  end;

  { 3. Clean up old installed binary directory when relocating to a new custom directory }
  CleanupMovedInstallDir(InstalledDir);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    MigrateConfigAndAutostart();
end;

function InitializeUninstall(): Boolean;
begin
  StopRunningLumenBar();
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppDataDir: string;
  PromptText: string;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, '{#RunRegKey}', '{#RunRegValue}');

    AppDataDir := GetAppDataDir();
    if DirExists(AppDataDir) and (not UninstallSilent) then
    begin
      if IsChineseUI() then
        PromptText := '是否同时删除 LumenBar 的个人配置与歌词缓存？' + #13#10 +
                      '(' + AppDataDir + ')' + #13#10#13#10 +
                      '选择「否」将保留您的全部设置，以便日后重新安装时无缝恢复。'
      else
        PromptText := 'Do you also want to delete LumenBar personal configuration and lyrics cache?' + #13#10 +
                      '(' + AppDataDir + ')' + #13#10#13#10 +
                      'Choose "No" to keep your settings for seamless restoration on future installs.';

      if MsgBox(PromptText, mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(AppDataDir, True, True, True);
    end;
  end;
end;
