; Haze 安裝檔（Inno Setup 6）。不要直接編這份，用 tools/build-release.ps1，它會帶入版本號和 exe 位置。
;   ISCC /DAppVersion=0.1.0 /DSourceExe=...\Haze.exe /DOutputDir=...\dist installer\haze.iss
;
; 重要（見 docs/release.md）：
; - 裝在使用者自己的資料夾、不要系統管理員權限：Haze 本來就用一般權限跑，開機自動啟動也寫在 HKCU。
; - 絕對不能讓安裝程式強制關掉 Haze（CloseApplications=no）：被鎖住的視窗要等 Haze 重開才會還原，
;   解除安裝後 Haze 不會再開，那些視窗就回不來了。
; - Haze 在跑的話，用具名事件請 Haze 自己走「結束 Haze」（驗證 → 全部解鎖 → 結束），等它結束再繼續；
;   使用者取消或舊版 Haze 收不到，就跳說明（[Code] 的 AskHazeToQuit）。名字要跟 src/win/instance.rs 一樣。

#ifndef AppVersion
  #error 要帶版本號：/DAppVersion=x.y.z
#endif
#ifndef SourceExe
  #error 要帶 exe 位置：/DSourceExe=...\Haze.exe
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
; AppId 固定不變，升級和解除安裝都靠它認出同一個程式。
AppId={{8B3F6C1E-2D4A-4E7B-9F15-6A2C3D8E4B70}
AppName=Haze
AppVersion={#AppVersion}
AppVerName=Haze {#AppVersion}
AppPublisher=lx-kvn
AppPublisherURL=https://github.com/lx-kvn/Haze
AppSupportURL=https://github.com/lx-kvn/Haze/issues
AppUpdatesURL=https://github.com/lx-kvn/Haze/releases
DefaultDirName={autopf}\Haze
DefaultGroupName=Haze
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; 不用 AppMutex：內建的檢查只會說「程式在執行」，Haze 改成自己處理（[Code]），見檔案開頭。
CloseApplications=no
RestartApplications=no
LicenseFile=..\LICENSE
SetupIconFile=..\assets\icon\haze.ico
UninstallDisplayIcon={app}\Haze.exe
UninstallDisplayName=Haze
WizardStyle=modern
OutputDir={#OutputDir}
OutputBaseFilename=Haze-{#AppVersion}-setup-x64
Compression=lzma2/max
SolidCompression=yes
VersionInfoVersion={#AppVersion}
VersionInfoProductName=Haze
VersionInfoDescription=Haze Setup
VersionInfoCompany=lx-kvn
VersionInfoCopyright=Copyright (c) 2026 lx-kvn. MIT License.
VersionInfoProductVersion={#AppVersion}

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"

[Messages]
; 內建的是「Setup cannot continue. Please click Cancel to exit.」，接在 HazeStillRunningSetup 後面會跟「按上一步、下一步重試」矛盾。
; 這句也用在「上次安裝沒做完、要先重開機」，所以寫成兩種情況都說得通的（2026-12-04）。
en.CannotContinue=To leave Setup, click Cancel.

[CustomMessages]
en.HazeStillRunningUninstall=Haze is still running, so it hasn't been uninstalled.%n%nHaze has to quit first, so that any locked windows come back. Click Retry and verify in Haze's window, or quit Haze from its tray icon (Quit Haze) and then click Retry.
en.HazeStillRunningSetup=Haze is still running, so Setup can't continue yet.%n%nHaze has to quit first, so that any locked windows come back. To try again, click Back, then Next, and verify in Haze's window. You can also quit Haze from its tray icon (Quit Haze) first.
en.DeleteDataPrompt=Also delete Haze's settings and master password?%n%n(%1)%n%nChoose No to keep them for a future reinstall.

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "Haze.exe"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Haze"; Filename: "{app}\Haze.exe"

[Run]
Filename: "{app}\Haze.exe"; Description: "{cm:LaunchProgram,Haze}"; Flags: nowait postinstall skipifsilent

[Code]
const
  HazeMutex = 'Local\Haze-SingleInstance-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4';
  HazeExitRequest = 'Local\Haze-RequestExit-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4';
  HazeExitCancelled = 'Local\Haze-ExitCancelled-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4';
  EVENT_MODIFY_STATE = $0002;
  SYNCHRONIZE = $00100000;
  ASFW_ANY = $FFFFFFFF;
  PM_REMOVE = 1;
  WaitLimitMs = 600000;  { 最多等 10 分鐘：使用者要打密碼或用 Windows Hello }
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';

function OpenEvent(dwDesiredAccess: DWORD; bInheritHandle: BOOL; lpName: String): THandle;
  external 'OpenEventW@kernel32.dll stdcall';
function SetEvent(hEvent: THandle): BOOL;
  external 'SetEvent@kernel32.dll stdcall';
function ResetEvent(hEvent: THandle): BOOL;
  external 'ResetEvent@kernel32.dll stdcall';
function WaitForSingleObject(hHandle: THandle; dwMilliseconds: DWORD): DWORD;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(hObject: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';
function AllowSetForegroundWindow(dwProcessId: DWORD): BOOL;
  external 'AllowSetForegroundWindow@user32.dll stdcall';

{ 視窗訊息（MSG）。只是原封不動交給 TranslateMessage／DispatchMessage，不讀內容，
  所以用 12 個 32 位元欄位湊足 48 bytes（64 位元版 MSG 的大小），32 位元的 28 bytes 也放得下。 }
type
  TWinMsg = record
    F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12: LongWord;
  end;

function PeekMessage(var Msg: TWinMsg; Wnd: HWND; FilterMin, FilterMax, RemoveMsg: UINT): BOOL;
  external 'PeekMessageW@user32.dll stdcall';
function TranslateMessage(var Msg: TWinMsg): BOOL;
  external 'TranslateMessage@user32.dll stdcall';
function DispatchMessage(var Msg: TWinMsg): Longint;
  external 'DispatchMessageW@user32.dll stdcall';
function GetTickCount(): DWORD;
  external 'GetTickCount@kernel32.dll stdcall';

var
  { 正在等 Haze 結束：擋掉「取消」（見 CancelButtonClick） }
  WaitingForHaze: Boolean;

{ 等一段時間，但這段時間照樣處理視窗訊息，不要用 Sleep 乾等（2026-12-04）：
  乾等時安裝程式視窗沒在處理訊息，Haze 0.1.1 跳驗證視窗搶焦點時會被它拖住、兩邊互等卡死
  （見 docs/release.md「已開著 0.1.1 再裝一次」），安裝程式視窗也會變成「沒有回應」。 }
procedure WaitPumping(Ms: Integer);
var
  Msg: TWinMsg;
  Start: DWORD;
begin
  Start := GetTickCount();
  repeat
    while PeekMessage(Msg, 0, 0, 0, PM_REMOVE) do
    begin
      TranslateMessage(Msg);
      DispatchMessage(Msg);
    end;
    Sleep(15);
  until GetTickCount() - Start >= Ms;
end;

function HazeRunning(): Boolean;
begin
  Result := CheckForMutexes(HazeMutex);
end;

{ 請 Haze 走「結束 Haze」，等它真的結束。回傳 True = Haze 已經不在跑了。
  使用者在 Haze 的驗證視窗按取消、或是舊版 Haze 沒有這兩個事件，就回 False。 }
function AskHazeToQuit(): Boolean;
var
  Req, Cancelled: THandle;
  Waited: Integer;
begin
  Result := not HazeRunning();
  if Result then Exit;
  Req := OpenEvent(EVENT_MODIFY_STATE, False, HazeExitRequest);
  Cancelled := OpenEvent(SYNCHRONIZE or EVENT_MODIFY_STATE, False, HazeExitCancelled);
  if (Req <> 0) and (Cancelled <> 0) then
  begin
    Log('Haze 在跑：請它結束，等它驗證完');
    ResetEvent(Cancelled);
    { 讓 Haze 的驗證視窗可以跳到最前面，不然會被藏在安裝程式或設定後面 }
    AllowSetForegroundWindow(ASFW_ANY);
    SetEvent(Req);
    Waited := 0;
    while HazeRunning() and (Waited < WaitLimitMs) do
    begin
      if WaitForSingleObject(Cancelled, 0) = 0 then
      begin
        Log('使用者在 Haze 的驗證視窗按了取消');
        Break;
      end;
      WaitPumping(200);
      Waited := Waited + 200;
    end;
  end
  else
    Log('Haze 在跑，但收不到結束請求（舊版？）');
  if Req <> 0 then CloseHandle(Req);
  if Cancelled <> 0 then CloseHandle(Cancelled);
  Result := not HazeRunning();
end;

{ 安裝／升級：按下「安裝」之後、複製檔案之前。回傳非空字串就停在「準備安裝」頁並顯示原因。 }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  BackOn, NextOn: Boolean;
begin
  Result := '';
  { 等的時候安裝程式照樣處理訊息（WaitPumping），按鈕要先擋住，免得在等的中途換頁或結束安裝程式。
    要中止就在 Haze 的驗證視窗按取消。 }
  BackOn := WizardForm.BackButton.Enabled;
  NextOn := WizardForm.NextButton.Enabled;
  WizardForm.BackButton.Enabled := False;
  WizardForm.NextButton.Enabled := False;
  WaitingForHaze := True;
  try
    if not AskHazeToQuit() then
      Result := CustomMessage('HazeStillRunningSetup');
  finally
    WaitingForHaze := False;
    WizardForm.BackButton.Enabled := BackOn;
    WizardForm.NextButton.Enabled := NextOn;
  end;
end;

{ 等 Haze 結束時按「取消」或關掉視窗：不理它（取消要在 Haze 的驗證視窗按）。 }
procedure CancelButtonClick(CurPageID: Integer; var Cancel, Confirm: Boolean);
begin
  if WaitingForHaze then
  begin
    Cancel := False;
    Confirm := False;
  end;
end;

{ 開機自動啟動是 Haze 自己寫的（src/win/autostart.rs），只在它指向這次裝的位置時才刪，
  免得刪到使用者另外放的免安裝版。 }
procedure RemoveAutostart();
var
  Cmd: String;
begin
  if RegQueryStringValue(HKCU, RunKey, 'Haze', Cmd) then
    if Pos(Lowercase(ExpandConstant('{app}')), Lowercase(Cmd)) > 0 then
    begin
      RegDeleteValue(HKCU, RunKey, 'Haze');
      RegDeleteValue(HKCU, ApprovedKey, 'Haze');
    end;
end;

{ 把 Haze 上次當機或被強制關掉時還藏著的視窗放回來（Haze.exe --recover-only，src/app.rs 的 RECOVER_ONLY_ARG）。
  鎖定紀錄只有 Haze 啟動時才會讀；使用者當機後沒再開 Haze 就解除安裝，視窗會一直藏著（2026-12-04）。
  要在確定 Haze 沒在跑之後呼叫；Haze 在跑的話這個模式什麼都不做。舊版 exe 不認得這個參數會整個開起來，
  所以只能跑「這次裝的」那一版：安裝時在複製完檔案之後，解除安裝時在刪檔案之前（裝的就是跟這份解除安裝程式同一版）。 }
procedure RecoverLockedWindows();
var
  Exe: String;
  Code: Integer;
begin
  Exe := ExpandConstant('{app}\Haze.exe');
  if not FileExists(Exe) then Exit;
  if Exec(Exe, '--recover-only', '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Log(Format('只還原模式結束，代碼 %d', [Code]))
  else
    Log(Format('只還原模式跑不起來：%s', [SysErrorMessage(Code)]));
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    RecoverLockedWindows();
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  { 「確定要移除嗎」之後、刪檔案之前 }
  if CurUninstallStep = usAppMutexCheck then
  begin
    while not AskHazeToQuit() do
      if SuppressibleMsgBox(CustomMessage('HazeStillRunningUninstall'), mbError, MB_RETRYCANCEL, IDCANCEL) = IDCANCEL then
        Abort;
    RecoverLockedWindows();
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveAutostart();
    DataDir := ExpandConstant('{userappdata}\Haze');
    if DirExists(DataDir) and not UninstallSilent then
      if MsgBox(FmtMessage(CustomMessage('DeleteDataPrompt'), [DataDir]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(DataDir, True, True, True);
  end;
end;
