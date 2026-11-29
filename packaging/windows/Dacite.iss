; Dacite 的 Windows 安装包（Inno Setup 7；6.x 的 Languages 里没有简体中文）。
;
; 先出 dist/Dacite（packaging/windows/package.sh），再在仓库根目录编译：
;   iscc packaging\windows\Dacite.iss
; 版本取自 dacite.exe 的 VERSIONINFO（build.rs 从 Cargo.toml 写入，免得两处维护），
; 也可以用 /DVersion=x.y.z 覆盖。

#define Root AddBackslash(SourcePath) + "..\.."
#define Dist Root + "\dist"
#ifndef Version
  #define Version GetStringFileInfo(Dist + "\Dacite\dacite.exe", "FileVersion")
#endif

[Setup]
; 安装、升级、卸载靠它认作同一个程序：写进卸载日志和卸载注册表项，发布后不要再改。
AppId={{CB51D2D2-5EEF-4ADF-8420-ADEF4062E080}
AppName=Dacite
AppVersion={#Version}
AppVerName=Dacite {#Version}
AppPublisher=a_out_
AppPublisherURL=https://github.com/aout1145/dmcl
AppSupportURL=https://github.com/aout1145/dmcl/issues
AppUpdatesURL=https://github.com/aout1145/dmcl/releases
LicenseFile={#Root}\LICENSE
DefaultDirName={autopf}\Dacite
DisableProgramGroupPage=yes
; 默认给所有用户装（Program Files）；安装时可以改选「仅为我」，那时装到
; %LOCALAPPDATA%\Programs，不需要管理员权限。
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=dialog
; ARM64 的 Windows 用 x64 模拟跑这份 x86_64 二进制。
ArchitecturesAllowed=x64compatible
OutputDir={#Dist}
OutputBaseFilename=Dacite-{#Version}-windows-x86_64-setup
SetupIconFile={#Root}\assets\icon.ico
UninstallDisplayIcon={app}\dacite.exe
; GTK 运行时文件多且重复度高，固体压缩收益明显。
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#Dist}\Dacite\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Dacite\Dacite"; Filename: "{app}\dacite.exe"
Name: "{autoprograms}\Dacite\{cm:UninstallProgram,Dacite}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Dacite"; Filename: "{app}\dacite.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\dacite.exe"; Description: "{cm:LaunchProgram,Dacite}"; Flags: nowait postinstall skipifsilent
