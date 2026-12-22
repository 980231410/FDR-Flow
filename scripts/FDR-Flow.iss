#define AppVersion GetVersionNumbersString(BuildDir + "\FDR Flow.exe")
[Setup]
AppId=FDRFlow.Windows.x64
AppName=FDR Flow
AppVersion={#Version}
VersionInfoProductTextVersion={#Version}
VersionInfoVersion={#AppVersion}
AppPublisher=FDR Flow
DefaultDirName={localappdata}\Programs\FDR Flow
DisableProgramGroupPage=yes
DisableReadyPage=no
UsePreviousAppDir=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.18362
SetupIconFile=..\assets\fd.ico
UninstallDisplayIcon={app}\FDR Flow.exe
OutputDir={#Destination}
OutputBaseFilename=FDR Flow-Setup-{#Version}-x64
WizardStyle=modern dark
Compression={#PackMode}
SolidCompression=yes
CloseApplications=no
RestartApplications=no
DisableWelcomePage=no
SetupLogging=yes

[Languages]
Name: "zhcn"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Messages]
WelcomeLabel2=安装程序将为当前用户安装 FDR Flow，并准备 8 个虚拟扬声器、5 个虚拟麦克风和 1 个应用入口。%n%n首次启用时，Windows 识别设备可能需要几分钟。快速启动默认开启，关闭软件后会保留轻量设备宿主，方便下次打开。可在“设置 → 设备管理”中关闭。%n%n安装程序会自动安装缺少的 USB/IP 驱动，或尝试修复不完整的安装。请允许 Windows 管理员授权。更新时会自动退出原安装目录中的 FDR Flow 并恢复音频路由，混音将短暂中断。
FinishedLabel=FDR Flow 已安装。打开软件后将按混音页面的通道与混音设置启用设备。

[InstallDelete]
Type: files; Name: "{app}\Runtime\FDDeviceHost.dll"
Type: files; Name: "{app}\Runtime\FDDeviceHost.deps.json"
Type: files; Name: "{app}\Runtime\FDDeviceHost.runtimeconfig.json"
Type: files; Name: "{app}\Models\fastenhancer_t_48k.onnx"
Type: files; Name: "{app}\licenses\FastEnhancer.txt"

[Files]
Source: "{#BuildDir}\*"; DestDir: "{app}"; Excludes: "Drivers\*"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#UpdateTool}"; Flags: dontcopy noencryption
Source: "{#Driver}"; DestName: "FD-USBip.exe"; Flags: dontcopy noencryption

[Run]
Filename: "{app}\FDR Flow.exe"; WorkingDir: "{app}"; Description: "立即运行 FDR Flow"; Flags: nowait postinstall skipifsilent

[Code]
var
  DeviceHint: TNewStaticText;
  DriverPage: TOutputProgressWizardPage;
  IsUpgrade, OptionsShown: Boolean;
  AutoStartBox, DesktopBox: TNewCheckBox;
  Prepared: Boolean;
  DeleteDevices, DeleteProfile, DeleteUsbip, DeviceRestart, DriverRestart, InteractiveRemoval: Boolean;

procedure InitializeWizard;
begin
  IsUpgrade := RegKeyExists(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\FDRFlow.Windows.x64_is1');
  DriverPage := CreateOutputProgressPage('正在准备 USB/IP 驱动', 'FDR Flow 需要此驱动来创建 14 个虚拟音频设备。');
  DeviceHint := TNewStaticText.Create(WizardForm);
  DeviceHint.Parent := WizardForm.InstallingPage;
  DeviceHint.Left := WizardForm.ProgressGauge.Left;
  DeviceHint.Top := WizardForm.ProgressGauge.Top + WizardForm.ProgressGauge.Height + ScaleY(16);
  DeviceHint.AutoSize := False;
  DeviceHint.Width := WizardForm.ProgressGauge.Width;
  DeviceHint.Height := ScaleY(92);
  DeviceHint.WordWrap := True;
  DeviceHint.Caption := '首次安装或首次打开软件时，Windows 识别 14 个音频设备可能需要几分钟。请耐心等待。' + #13#10 + #13#10 +
    '快速启动默认开启。退出后会禁用设备，并保留轻量宿主以便下次快速连接。可在“设置 → 设备管理”中关闭。';
end;

function MatchesShortcut(const Link: String): Boolean;
var Shell, Shortcut: Variant;
begin
  Result := False;
  if not FileExists(Link) then Exit;
  try
    Shell := CreateOleObject('WScript.Shell');
    Shortcut := Shell.CreateShortcut(Link);
    Result := CompareText(Shortcut.TargetPath, ExpandConstant('{app}\FDR Flow.exe')) = 0;
  except
    Log('Cannot inspect shortcut: ' + Link);
  end;
end;

procedure RemoveOwnShortcut(const Link: String);
begin
  if MatchesShortcut(Link) then DeleteFile(Link);
end;

function FinishOption(Y: Integer; Title: String; Initial: Boolean): TNewCheckBox;
begin
  Result := TNewCheckBox.Create(WizardForm);
  Result.Parent := WizardForm.FinishedPage;
  Result.SetBounds(WizardForm.RunList.Left + ScaleX(6), Y, WizardForm.RunList.Width - ScaleX(6), ScaleY(24));
  Result.Caption := Title;
  Result.Checked := Initial;
end;

procedure CurPageChanged(CurPageID: Integer);
var Y, Step: Integer;
begin
  if (CurPageID <> wpFinished) or WizardSilent or OptionsShown then Exit;
  if IsUpgrade then begin
    WizardForm.RunList.Visible := False;
    Exit;
  end;
  OptionsShown := True;
  Y := WizardForm.FinishedLabel.Top + WizardForm.FinishedLabel.Height;
  Step := ScaleY(27);
  DesktopBox := FinishOption(Y, '创建桌面图标', True);
  AutoStartBox := FinishOption(Y + Step, '开机自启动（仅在托盘运行）', True);
  WizardForm.RunList.SetBounds(WizardForm.RunList.Left, Y + 2 * Step + ScaleY(5), WizardForm.RunList.Width, ScaleY(32));
end;

procedure AddLink(const Link: String);
begin
  if FileExists(Link) then begin
    if not MatchesShortcut(Link) then
      RaiseException('已存在其他同名快捷方式，未覆盖：' + Link);
    Exit;
  end;
  CreateShellLink(Link, 'FDR Flow', ExpandConstant('{app}\FDR Flow.exe'), '',
    ExpandConstant('{app}'), ExpandConstant('{app}\FDR Flow.exe'), 0, SW_SHOWNORMAL);
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var Command, Existing: String;
begin
  Result := True;
  if (CurPageID <> wpFinished) or not OptionsShown then Exit;
  try
    if DesktopBox.Checked then AddLink(ExpandConstant('{userdesktop}\FDR Flow.lnk'))
    else RemoveOwnShortcut(ExpandConstant('{userdesktop}\FDR Flow.lnk'));
    Command := ExpandConstant('"{app}\FDR Flow.exe" --tray');
    if AutoStartBox.Checked then begin
      if Length(Command) > 260 then RaiseException('安装路径太长，无法设置开机自启动。');
      if not RegWriteStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FDR Flow', Command) then
        RaiseException('无法写入开机自启动项。');
    end else if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FDR Flow', Existing) and
      (CompareText(Existing, Command) = 0) then
        if not RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FDR Flow') then
          RaiseException('无法关闭开机自启动。');
  except
    MsgBox(GetExceptionMessage, mbError, MB_OK);
    Result := False;
  end;
end;

function ReleaseHost: Boolean;
var Code: Integer; Args: String;
begin
  Args := '--release-setup-host';
  if IsUninstaller and (DeleteDevices or DeleteUsbip) then Args := '--release-uninstall-host';
  Result := True;
  if not FileExists(ExpandConstant('{app}\FDR Flow.exe')) then Exit;
  Result := Exec(ExpandConstant('{app}\FDR Flow.exe'), Args, ExpandConstant('{app}'), SW_HIDE,
                 ewWaitUntilTerminated, Code) and (Code = 0);
end;

function OptionBox(Form: TSetupForm; Y: Integer; Title: String; Initial: Boolean): TNewCheckBox;
begin
  Result := TNewCheckBox.Create(Form);
  Result.Parent := Form;
  Result.SetBounds(ScaleX(22), ScaleY(Y), ScaleX(440), ScaleY(26));
  Result.Caption := Title;
  Result.Checked := Initial;
end;

procedure Note(Form: TSetupForm; Y: Integer; Text: String);
var LabelText: TNewStaticText;
begin
  LabelText := TNewStaticText.Create(Form);
  LabelText.Parent := Form;
  LabelText.AutoSize := False;
  LabelText.WordWrap := True;
  LabelText.SetBounds(ScaleX(43), ScaleY(Y), ScaleX(415), ScaleY(36));
  LabelText.Caption := Text;
end;

function ChooseRemoval: Boolean;
var
  Form: TSetupForm;
  Devices, Profile, Driver: TNewCheckBox;
  Next, Cancel: TNewButton;
begin
  Form := CreateCustomForm(480, 268, False, False);
  try
    Form.Caption := '卸载 FDR Flow · 清理选项';
    Form.Position := poScreenCenter;
    Devices := OptionBox(Form, 14, '移除 14 个虚拟设备及其设备注册（含 FD Mixer）', True);
    Note(Form, 41, '需要管理员授权。旧版 FD Mixer 共用的设备也会移除。Windows 可能保留已移除设备的受保护历史记录。');
    Profile := OptionBox(Form, 82, '删除个人配置及音效预设', False);
    Note(Form, 109, '删除当前用户的路由、应用规则、音效收藏及偏好设置。此操作无法撤销。');
    Driver := OptionBox(Form, 148, '卸载 USBip 驱动（其他软件可能依赖）', False);
    Note(Form, 175, '由 FDR Flow 静默卸载 USB/IP。其他使用该驱动的虚拟设备可能停止工作。');
    Next := TNewButton.Create(Form);
    Next.Parent := Form;
    Next.SetBounds(ScaleX(250), ScaleY(220), ScaleX(102), ScaleY(30));
    Next.Caption := '继续卸载';
    Next.ModalResult := mrOk;
    Next.Default := True;
    Cancel := TNewButton.Create(Form);
    Cancel.Parent := Form;
    Cancel.SetBounds(ScaleX(362), ScaleY(220), ScaleX(96), ScaleY(30));
    Cancel.Caption := '取消';
    Cancel.ModalResult := mrCancel;
    Cancel.Cancel := True;
    Result := Form.ShowModal = mrOk;
    if Result then begin
      DeleteDevices := Devices.Checked;
      DeleteProfile := Profile.Checked;
      DeleteUsbip := Driver.Checked;
      if DeleteUsbip and not DeleteDevices then
        Result := MsgBox('卸载驱动后，保留的虚拟端点将不可用。仍要卸载驱动吗？', mbConfirmation, MB_YESNO) = IDYES;
    end;
  finally
    Form.Free;
  end;
end;

function StopForUninstall: Boolean;
var Code: Integer; Helper: String;
begin
  Result := False;
  { ReleaseHost alone cannot acquire the mixer mutex while the tray is running. }
  Helper := ExpandConstant('{app}\Runtime\FD-SetupUpdate.exe');
  if FileExists(Helper) and FileExists(ExpandConstant('{app}\FDR Flow.exe')) then begin
    Code := -1;
    if not Exec(Helper, AddQuotes(ExpandConstant('{app}')) + ' --uninstall',
        ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then begin
      Log('FDR Flow tray shutdown failed: ' + IntToStr(Code));
      SuppressibleMsgBox('无法正常退出本目录中的 FDR Flow。请从托盘选择“退出并恢复音频”后重试。', mbError, MB_OK, IDOK);
      Exit;
    end;
  end;
  Result := ReleaseHost;
  if not Result then
    SuppressibleMsgBox('请从托盘退出 FDR Flow 及其他副本，等待设备宿主释放后再卸载。', mbError, MB_OK, IDOK);
end;

function InitializeUninstall: Boolean;
var Progress: TSetupForm;
begin
  DeleteDevices := True;
  InteractiveRemoval := ExpandConstant('{param:FLOWOPTIONS|0}') = '1';
  if UninstallSilent and not InteractiveRemoval then begin
    Result := StopForUninstall;
    Exit;
  end;
  Result := False;
  if not ChooseRemoval then Exit;
  Progress := CreateCustomForm(440, 90, False, False);
  try
    Progress.Caption := '卸载 FDR Flow';
    Progress.Position := poScreenCenter;
    Progress.BorderIcons := [];
    Note(Progress, 26, '正在退出 FDR Flow、恢复音频路由并释放设备…');
    Progress.Show;
    Progress.Update;
    Result := StopForUninstall;
  finally
    Progress.Free;
  end;
end;

procedure WarnCleanup(MessageText: String);
begin
  Log(MessageText);
  SuppressibleMsgBox(MessageText, mbError, MB_OK, IDOK);
end;

function RemoveDevices: Boolean;
var Code: Integer;
begin
  Result := False;
  if not ShellExec('runas', ExpandConstant('{app}\FDR Flow.exe'), '--uninstall-fd-devices',
      ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code) then begin
    WarnCleanup('未获得设备清理授权或无法启动清理程序。虚拟设备可能仍然保留。');
    Exit;
  end;
  Log('FDR Flow device cleanup result: ' + IntToStr(Code));
  DeviceRestart := Code = 3010;
  Result := (Code = 0) or DeviceRestart;
  if Code = 3 then
    WarnCleanup('其他 FDR Flow 副本或设备宿主仍在运行，已跳过设备清理。')
  else if not Result then
    WarnCleanup('未能清理全部设备，请检查 %LOCALAPPDATA%\FDRFlow\cleanup.log。');
end;

procedure ClearSettings;
var FileName: String;
begin
  FileName := ExpandConstant('{localappdata}\FDRFlow\window.json');
  if FileExists(FileName) and not DeleteFile(FileName) then WarnCleanup('未能删除窗口位置。');
  FileName := ExpandConstant('{localappdata}\FDRFlow\mixer.json');
  if FileExists(FileName) and not DeleteFile(FileName) then
    WarnCleanup('未能删除个人配置，请检查文件是否被占用。');
  if FileExists(ExpandConstant('{localappdata}\FDRFlow\eq-library.json')) and
     not DeleteFile(ExpandConstant('{localappdata}\FDRFlow\eq-library.json')) then WarnCleanup('未能删除均衡器预设缓存。');
  if FileExists(FileName + '.tmp') and not DeleteFile(FileName + '.tmp') then
    WarnCleanup('未能删除临时配置。');
  if FileExists(FileName + '.bak') and not DeleteFile(FileName + '.bak') then WarnCleanup('未能删除配置备份。');
  if FileExists(FileName + '.bad') and not DeleteFile(FileName + '.bad') then WarnCleanup('未能删除损坏的配置副本。');
  if FileExists(FileName + '.before-fx-v6') and not DeleteFile(FileName + '.before-fx-v6') then WarnCleanup('未能删除旧音效配置备份。');
  if FileExists(FileName + '.before-eq-v5') and not DeleteFile(FileName + '.before-eq-v5') then WarnCleanup('未能删除旧均衡器配置备份。');
end;

function DriverMarked(const ServiceName: String): Boolean;
var Flag: Cardinal;
begin
  Result := RegQueryDWordValue(HKLM64, 'SYSTEM\CurrentControlSet\Services\' + ServiceName, 'DeleteFlag', Flag) and (Flag = 1);
end;

function UsbipPendingRemoval: Boolean;
begin
  Result := DriverMarked('usbip2_ude') or DriverMarked('usbip2_filter');
end;

function DriverRemains(const ServiceName: String): Boolean;
begin
  Result := RegKeyExists(HKLM64, 'SYSTEM\CurrentControlSet\Services\' + ServiceName) and not DriverMarked(ServiceName);
end;

function UsbipStillPresent(const Key, Folder: String): Boolean;
begin
  Result := FileExists(Folder + '\usbip.exe') or RegKeyExists(HKLM64, Key) or
    RegKeyExists(HKLM32, Key) or DriverRemains('usbip2_ude') or DriverRemains('usbip2_filter');
end;

procedure VerifyUsbipRemoval(const Key, Folder: String; Code: Integer);
var Attempt: Integer;
begin
  UninstallProgressForm.StatusLabel.Caption := '正在核对 USB/IP 客户端和驱动服务…';
  UninstallProgressForm.Update;
  Log('USB/IP uninstall result: ' + IntToStr(Code));
  { Windows can release files, registry entries and service handles at different times. }
  for Attempt := 1 to 32 do begin
    if not UsbipStillPresent(Key, Folder) then Break;
    Sleep(250);
  end;
  if UsbipStillPresent(Key, Folder) then
    Log('USB/IP cleanup not confirmed after recheck; continuing FDR Flow removal');
  if UsbipPendingRemoval or (Code = 3010) then begin
    Log('USB/IP removal pending Windows restart');
    DriverRestart := True;
  end else if Code <> 0 then
    WarnCleanup('USB/IP 卸载程序返回异常代码 ' + IntToStr(Code) + '，请检查系统设备状态。');
end;

procedure RemoveUsbip;
var
  Key, Folder, FileName, Command: String;
  Code: Integer;
begin
  Key := 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{199505b0-b93d-4521-a8c7-897818e0205a}_is1';
  Folder := ExpandConstant('{commonpf64}\USBip');
  FileName := Folder + '\unins000.exe';
  if not RegQueryStringValue(HKLM64, Key, 'UninstallString', Command) then
    if not RegQueryStringValue(HKLM32, Key, 'UninstallString', Command) then Command := '';
  { Only use the known machine installation. Never execute an arbitrary registry command. }
  if (not FileExists(FileName)) or
     (CompareText(Copy(Command, 1, Length(FileName)+2), '"' + FileName + '"') <> 0) then begin
    VerifyUsbipRemoval(Key, Folder, 0);
    Exit;
  end;
  UninstallProgressForm.StatusLabel.Caption := '正在卸载 USB/IP 驱动，请留意 Windows 的授权提示…';
  UninstallProgressForm.Update;
  if not ShellExec('runas', FileName, '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART', Folder, SW_HIDE, ewWaitUntilTerminated, Code) then begin
    WarnCleanup('未能启动 USB/IP 卸载程序，请允许管理员授权后重试。'); Abort;
    Exit;
  end;
  VerifyUsbipRemoval(Key, Folder, Code);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var StartupCommand: String;
begin
  { Run only after final confirmation, while the installed helper still exists. }
  if CurUninstallStep = usPostUninstall then begin
    if DriverRestart then
      SuppressibleMsgBox('USB/IP 驱动将在下次重启 Windows 后完成移除', mbInformation, MB_OK, IDOK)
    else if DeviceRestart then
      SuppressibleMsgBox('Windows 需要在下次重启后才能完成虚拟设备清理。', mbInformation, MB_OK, IDOK);
    Exit;
  end;
  if CurUninstallStep <> usUninstall then Exit;
  if not UninstallSilent then UninstallProgressForm.Show;
  if DeleteDevices then begin
    UninstallProgressForm.StatusLabel.Caption := '正在清理 14 个共享虚拟设备…';
    UninstallProgressForm.Update;
    if not RemoveDevices then Abort;
  end;
  if DeleteUsbip then RemoveUsbip;
  if DeleteProfile then ClearSettings;
  RemoveOwnShortcut(ExpandConstant('{userdesktop}\FDR Flow.lnk'));
  RemoveOwnShortcut(ExpandConstant('{userprograms}\FDR Flow.lnk'));
  if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FDR Flow', StartupCommand) and
     ((CompareText(StartupCommand, ExpandConstant('"{app}\FDR Flow.exe"')) = 0) or
      (CompareText(StartupCommand, ExpandConstant('"{app}\FDR Flow.exe" --tray')) = 0)) then
    if not RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FDR Flow') then
      WarnCleanup('无法移除 FDR Flow 的开机自启动项。');
end;

function NeedsUsbip: Boolean;
var StartMode: Cardinal;
begin
  Result := not FileExists(ExpandConstant('{commonpf64}\USBip\usbip.exe')) or
    not RegQueryDWordValue(HKLM64, 'SYSTEM\CurrentControlSet\Services\usbip2_ude', 'Start', StartMode) or (StartMode = 4);
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo,
  MemoTypeInfo, MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
begin
  Result := '';
  if NeedsUsbip then begin
    Result := '安装前请注意' + NewLine +
      'USB/IP 缺失或安装不完整，安装程序将请求管理员权限自动安装或修复驱动。' + NewLine +
      '安装时 USB 设备可能短暂断开。若 Windows 提示重启，控制器就绪后仍可先使用，稍后重启完成设备设置。' + NewLine +
      '包括键盘、鼠标、耳机、麦克风、摄像头、U 盘和移动硬盘等。' + NewLine +
      '请先完成文件传输，暂停录音、直播和视频通话。';
  end;
  if MemoUserInfoInfo <> '' then Result := Result + NewLine + NewLine + MemoUserInfoInfo;
  if MemoDirInfo <> '' then Result := Result + NewLine + NewLine + MemoDirInfo;
  if MemoTypeInfo <> '' then Result := Result + NewLine + NewLine + MemoTypeInfo;
  if MemoComponentsInfo <> '' then Result := Result + NewLine + NewLine + MemoComponentsInfo;
  if MemoGroupInfo <> '' then Result := Result + NewLine + NewLine + MemoGroupInfo;
  if MemoTasksInfo <> '' then Result := Result + NewLine + NewLine + MemoTasksInfo;
  Result := Trim(Result);
end;

procedure DriverStep(Step: Integer; const Caption, Detail: String);
begin
  Log('USB/IP step ' + IntToStr(Step) + ': ' + Caption);
  DriverPage.SetText('第 ' + IntToStr(Step) + ' / 4 步   ' + Caption, Detail);
  DriverPage.SetProgress(Step - 1, 4);
  WizardForm.Update;
end;

function ProbeController(var Status: Integer): Boolean;
begin
  Result := Exec(ExpandConstant('{tmp}\FD-SetupUpdate.exe'), '--probe-usbip', ExpandConstant('{tmp}'),
      SW_HIDE, ewWaitUntilTerminated, Status);
  Log('USB/IP controller probe: ' + IntToStr(Status));
end;

function PrepareUsbip: String;
var Driver, Operation: String; Code, ProbeCode: Integer;
begin
  Result := '';
  DriverPage.Show;
  try
    DriverStep(1, '检查 USB/IP 驱动', '正在检查客户端和虚拟控制器，已就绪时将跳过驱动安装。');
    if not ProbeController(ProbeCode) then begin
      Result := '无法启动 USB/IP 检测程序，请重新运行安装程序。'; Exit;
    end;
    if ProbeCode = 0 then begin
      DriverPage.SetProgress(4,4); Exit;
    end;
    if (ProbeCode <> 4) and (ProbeCode <> 5) then begin
      if ProbeCode = 6 then Result := 'USB/IP 控制器仍在启动，请稍后重试。'
      else Result := '无法确认 USB/IP 控制器状态，请检查权限并重试。状态码 ' + IntToStr(ProbeCode);
      Exit;
    end;
    if ProbeCode = 4 then Operation := '安装' else Operation := '修复';
    DriverStep(2, '提取并校验内置驱动', 'USB 设备可能短暂断开，请先完成文件传输。');
    Driver := ExpandConstant('{tmp}\FD-USBip.exe');
    if not FileExists(Driver) then ExtractTemporaryFile('FD-USBip.exe');
    if CompareText(GetSHA256OfFile(Driver), '{#DriverHash}') <> 0 then begin
      Result := 'USB/IP 安装文件校验未通过，请重新下载安装包。'; Exit;
    end;
    DriverStep(3, '正在' + Operation + ' USB/IP 驱动', '请允许 Windows 管理员授权。驱动安装期间进度条会暂时停留在此步骤。');
    if not ShellExec('runas', Driver, '/VERYSILENT /SUPPRESSMSGBOXES /SP- /NORESTART /RESTARTEXITCODE=3010 /TYPE=compact /TASKS="" /DIR="' + ExpandConstant('{commonpf64}\USBip') + '"',
        ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code) then begin
      if Code = 1223 then Result := '已取消管理员授权。安装 USB/IP 需要管理员权限，请重试。'
      else Result := '无法启动 USB/IP 安装程序。' + SysErrorMessage(Code);
      Exit;
    end;
    Log('USB/IP installer exit: ' + IntToStr(Code));
    DriverStep(4, '验证 USB/IP 虚拟控制器', '确认控制器可用后将继续安装 FDR Flow。');
    if not ProbeController(ProbeCode) then begin
      Result := '无法验证 USB/IP，请重新运行安装程序。'; Exit;
    end;
    if ProbeCode = 0 then begin
      DriverPage.SetProgress(4,4);
      if Code = 3010 then Log('USB/IP controller ready despite installer restart request');
      Exit;
    end;
    if UsbipPendingRemoval then
      Result := 'Windows 正在等待删除旧版 USB/IP 驱动。请重启电脑后重新运行 FDR Flow 安装程序，届时将自动安装驱动。'
    else if Code = 3010 then
      Result := 'USB/IP 需要重启 Windows 才能完成安装。请重启后重新运行 FDR Flow 安装程序。'
    else Result := 'USB/IP ' + Operation + '后控制器仍未就绪，请重试。驱动返回码 ' + IntToStr(Code) + '，检测状态 ' + IntToStr(ProbeCode) + '。';
  finally
    DriverPage.Hide;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var PreviousDir: String; Code: Integer;
begin
  Result := '';
  if FileExists(ExpandConstant('{app}\FDR Flow.exe')) then begin
    if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\FDRFlow.Windows.x64_is1',
      'InstallLocation', PreviousDir) and (PreviousDir <> '') and (CompareText(AddBackslash(PreviousDir), AddBackslash(ExpandConstant('{app}'))) <> 0) then begin
      Result := '这里已有其他 FDR Flow 副本。请返回并选择单独的安装目录。';
      Exit;
    end;
    WizardForm.PreparingLabel.Caption := '正在退出旧版 FDR Flow 并恢复音频路由…';
    ExtractTemporaryFile('FD-SetupUpdate.exe');
    Code := -1;
    if not Exec(ExpandConstant('{tmp}\FD-SetupUpdate.exe'), AddQuotes(ExpandConstant('{app}')),
      ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then begin
      Log('FDR Flow update preparation failed: ' + IntToStr(Code));
      if Code = 10001 then
        Result := '未识别到原安装记录。选择原安装目录或新的空目录。'
      else if Code = 10011 then
        Result := '上次编辑未能确认保存。为保护个人配置，本次更新已暂停。'
      else if Code = 1460 then
        Result := '等待运行中的程序释放文件超时。安装程序未替换文件。'
      else
        Result := '更新准备失败，未替换文件。错误码 ' + IntToStr(Code) + '。';
      Exit;
    end;
    IsUpgrade := True;
    Log('FDR Flow update: previous application stopped.');
    WizardForm.PreparingLabel.Caption := '正在释放快速启动设备宿主…';
  end;
  if not ReleaseHost then begin
    Result := '设备宿主仍在使用中。请退出其他 FDR Flow 副本，等待设备释放后重试。';
    Exit;
  end;
  if not FileExists(ExpandConstant('{tmp}\FD-SetupUpdate.exe')) then ExtractTemporaryFile('FD-SetupUpdate.exe');
  Result := PrepareUsbip;

end;

procedure DeviceProgress(const S: String; const Error, FirstLine: Boolean);
var Count: Integer;
begin
  Log(S);
  if Pos('FD_PORTS=', S) <> 1 then Exit;
  Count := StrToIntDef(Copy(S, 10, 4), 0);
  WizardForm.ProgressGauge.Position := WizardForm.ProgressGauge.Max * Count div 14;
  WizardForm.FilenameLabel.Caption := 'Windows 已就绪 ' + IntToStr(Count) + ' / 14';
end;

procedure RetireAudioFile(RelativeName, Expected: String);
var FileName: String;
begin
  FileName := ExpandConstant('{app}\') + RelativeName;
  if not FileExists(FileName) then Exit;
  try
    if CompareText(GetSHA256OfFile(FileName), Expected) = 0 then
      if not DeleteFile(FileName) then Log('Could not retire ' + RelativeName);
  except
    Log('Preserved unverified file ' + RelativeName);
  end;
end;

procedure RemoveManagedPayload;
var Code: Integer;
begin
  { Cleanup runs only after this upgrade has installed and validated the replacements. }
  if not IsUpgrade then Exit;
  RetireAudioFile('Models\DeepFilterNet3_ll.onnx', '5F35CF1A9EDB87F4BD70FBFE588862676C41100D03CEF69F699F00C5DF12E735');
  RetireAudioFile('Models\denoiser_model.onnx', 'B758C49D6708A5B7979E3DE185705A8A4915076C862FB17B1B304D9A72B75CDC');
  RetireAudioFile('Models\initial_states.npz', '1165503707B8859A6B650B6BB0DC5B6C55D30C2779D87502F97A77102B5D3872');
  RetireAudioFile('Models\meta.json', 'F069011A01849629AD23FBB1D00F4417CF106D5E316E3F7FBCBA65CCE3440818');
  Code := -1;
  if not Exec(ExpandConstant('{app}\Runtime\FD-SetupUpdate.exe'),
    AddQuotes(ExpandConstant('{app}')) + ' --clean-legacy', ExpandConstant('{app}'),
    SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
    Log('Managed payload cleanup deferred. Code ' + IntToStr(Code));
end;

procedure CurStepChanged(CurStep: TSetupStep);
var Code: Integer; StartupCommand: String;
begin
  if CurStep <> ssPostInstall then Exit;
  if not IsUpgrade then begin
    try
      AddLink(ExpandConstant('{userprograms}\FDR Flow.lnk'));
    except
      SuppressibleMsgBox(GetExceptionMessage, mbError, MB_OK, IDOK);
    end;
  end;
  if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FDR Flow', StartupCommand) and
     (CompareText(StartupCommand, ExpandConstant('"{app}\FDR Flow.exe"')) = 0) and (Length(StartupCommand) <= 253) then
    RegWriteStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'FDR Flow', StartupCommand + ' --tray');
  { Keep our options and progress, suppress the stock confirmation and completion dialogs. }
  if not RegWriteStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\FDRFlow.Windows.x64_is1', 'UninstallString',
    AddQuotes(ExpandConstant('{uninstallexe}')) + ' /FLOWOPTIONS=1 /SILENT /NORESTART') then
    Log('Could not update uninstall command');
  RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\FDRFlow.Windows.x64_is1', 'QuietUninstallString');
  WizardForm.StatusLabel.Caption := '正在准备 8 个虚拟扬声器、5 个虚拟麦克风和 1 个应用入口…';
  WizardForm.FilenameLabel.Caption := '正在检查已有音频设备…';
  WizardForm.ProgressGauge.Position := 0;
  Prepared := ExecAndLogOutput(ExpandConstant('{app}\FDR Flow.exe'), '--prepare-devices',
    ExpandConstant('{app}'), SW_HIDE, ewWaitUntilTerminated, Code, @DeviceProgress) and (Code = 0);
  Log('FDR Flow device preparation result: ' + IntToStr(Code));
  if Prepared then RemoveManagedPayload;
  if Prepared then WizardForm.ProgressGauge.Position := WizardForm.ProgressGauge.Max
  else SuppressibleMsgBox('软件已安装，但未能确认所有设备就绪。请退出其他 FDR Flow 实例，打开软件后在“设置 → 系统虚拟设备”中查看重试进度。', mbError, MB_OK, IDOK);
end;

function GetCustomSetupExitCode: Integer;
begin
  if Prepared then Result := 0 else Result := 10;
end;
