; Haze 安裝檔（Inno Setup 6）。不要直接編這份，用 tools/build-release.ps1，它會帶入版本號和 exe 位置。
;   ISCC /DAppVersion=0.1.0 /DSourceExe=...\Haze.exe /DOutputDir=...\dist installer\haze.iss
;
; 重要（見 docs/release.md）：
; - 裝在使用者自己的資料夾、不要系統管理員權限：Haze 本來就用一般權限跑，開機自動啟動也寫在 HKCU。
; - 絕對不能讓安裝程式強制關掉 Haze（CloseApplications=no）：被鎖住的視窗要等 Haze 重開才會還原，
;   解除安裝後 Haze 不會再開，那些視窗就回不來了。改用 AppMutex 偵測，請使用者從系統匣「結束 Haze」。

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
; 同一個登入工作階段只能有一個 Haze（src/win/instance.rs）；在跑的話請使用者自己結束。
AppMutex=Local\Haze-SingleInstance-6f1c2e9a-4b7d-4d35-9a0e-8c3f5b21d7e4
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

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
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
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';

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

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveAutostart();
    DataDir := ExpandConstant('{userappdata}\Haze');
    if DirExists(DataDir) and not UninstallSilent then
      if MsgBox(FmtMessage(CustomMessage('DeleteDataPrompt'), [DataDir]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(DataDir, True, True, True);
  end;
end;
