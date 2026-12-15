# RustCoodesk

基于 Rust (`x86_64-pc-windows-msvc`) 重写的 **Coodesker 桌面整理工具**——在不向 `explorer.exe` 注入系统钩子（消除 Win11 24H2 等环境下频繁闪退诱因）的前提下，复现桌面分区收纳、快速入口与原版配置兼容能力。

## 核心功能

当前版本的整理盒子会移动文件到 Cabinet。保留原路径的方案已完成隔离实验，详见[桌面图标过滤验证与迁移设计](docs/desktop-view-filtering.md)。

- **零注入桌面宿主与稳固桌面层级**：
  - 通过只读句柄探测定位 `Progman` / `WorkerW` / `SHELLDLL_DefView` / `SysListView32`，彻底告别因 `SetWindowsHookExW(WH_GETMESSAGE)` 注入 `explorer.exe` 导致的闪退；
  - 动态锚定多候选窗口 Z 序并采用原子无激活显示（`SWP_NOACTIVATE | SWP_SHOWWINDOW`），保证盒子始终紧贴桌面壁纸正上方、正常应用窗口下方，既不掉入壁纸背面也不会顶到其他应用前方；托盘支持开关切换 **“置顶查看桌面盒子 (Alt+D)”**。
- **桌面图标按项精确分离（已入盒归盒子，未入盒留桌面）**：
  - 收纳盒子中的文件归档于 `%LOCALAPPDATA%\RustCoodesk\Cabinet`（公共桌面受保护项按需单次 UAC 提权，拒绝提权则不收录，杜绝桌面与盒子双份重复），未整理/移出的项目原封不动留在系统桌面；
  - 支持从盒子右键 **“移出到桌面”** 或直接拖出盒子松开回到桌面，自动写入 **留桌白名单**（`desktop_pinned_items`）不再被自动整理吸回，并可在设置中心一键清空；
  - 关闭显示桌面盒子、解散盒子、退出或卸载软件时自动将收纳目录内图标放回原桌面。
- **多分辨率 / 远程桌面布局隔离与自动还原**：
  - 按「显示器像素布局 + 系统 DPI」独立记忆每个环境下的盒子坐标与尺寸；
  - 从高分辨率主屏（如 2K）切换到小屏/高缩放笔记本远程会话时自动等比缩放适配，返回本地 2K 屏重新打开后精准还原原始布局，并保留远程期间整理进盒子的文件。
- **桌面盒子与多标签整理**：
  - 按内置或自定义分类规则自动归类桌面文件、快捷方式与文件夹；
  - 支持盒子锁/解锁、各方向边缘平滑缩放、多选拖拽与移动、多标签页切换与文件夹映射（MapBox）；
  - 未选中长文件名限制最多两行并以省略号结尾、避免末行被半截裁切；单选选中时在原位置上方展开完整名称。
- **双击 Alt 快速盒子与双击桌面净屏**：
  - 双击 `Alt` 或快捷键在屏幕居中呼出快速盒子，支持即时搜索、上下键切换、回车打开、右上角 `×` 按钮点击关闭、`ESC` 退出及再次双击 `Alt` 关闭；
  - 双击桌面空白处同时隐藏所有收纳盒子与桌面剩余图标（净屏视图，不搬动收纳目录文件），再次双击同时恢复盒子与桌面原始未收纳图标。
- **兼容原版 Coodesker 布局与离线运行**：
  - 内置 Blowfish-LE ECB 编解码器（支持 `FindWindow` / `ShellExecute` 密钥及明文 JSON 回退），可直接读取或导入原版 `%APPDATA%\Coodesker\cache\desk.cache` 与 `layout\*.backup`，亦支持导出 `.backup` / `.rcbackup`；
  - 彻底离线运行，不连接原版许可激活、在线更新或遥测服务器。

## 安装与使用

前往 [Releases](https://github.com/deanzai/RustCoodesk/releases) 下载：

- **`RustCoodesk-Setup-x64.exe`**：原生 Windows 安装程序（默认安装至 `%LOCALAPPDATA%\RustCoodesk`，免管理员权限，支持开机自启、开始菜单/桌面快捷方式、自动迁移原版 Coodesker 布局及系统应用卸载）。
- **`RustCoodesk-v0.1.0-win64-portable.zip`**：绿色便携压缩包，解压后直接双击 `rust-coodesk.exe` 即可运行。

> 二进制采用静态 CRT (`+crt-static`) 编译，仅依赖 Windows 系统内置 DLL，无需额外安装 VC++ 运行库。

## 更新日志（近期修复）

- 重构桌面图标分离机制：实现“已整理图标入盒（`Cabinet`）、未整理/移出图标留桌面（保留白名单）”的按项精确分离，支持拖出到桌面、右键移出到桌面及关闭/退出/卸载自动还原；
- 修复点击“显示桌面盒子”后窗口层级顶到最前、影响其他应用操作的问题，并优化托盘置顶查看菜单与双向联动；
- 为双击 `Alt` 呼出的快速盒子新增右上角 `×` 关闭按键、`ESC` 退出、回车/方向键导航并修复再次双击 `Alt` 顺滑关闭；
- 修复切换其他应用或回到桌面后盒子掉到壁纸背面消失、需切全屏才刷新的 Z 序问题；
- 修复 2K 主机经 15.6 寸笔记本远程后再回本地屏幕时布局比例变形无法还原的问题。

### 常用命令行参数

- `--restore-coodesker`：自动导入本地最新的原版 Coodesker 备份/缓存布局并启动；
- `--smoke-check`：执行非 GUI 环境诊断，输出桌面枚举项、规则与窗口句柄状态；
- `createSchedulerTask` / `deleteSchedulerTask`：开启或关闭当前用户级开机自启；
- `activate` / `deactivate`：切换本地离线授权标志（纯本地配置写入）。

## 目录结构

- `src/`：Rust 主程序源码（UI 渲染、桌面宿主适配、Blowfish 布局导入导出、CLI/生命周期管理及 C ABI 导出层 [ffi.rs](src/ffi.rs)）
- `tests/`：集成测试
- `spec_coodesker.md`：基于 `rea` + 本地 Ghidra 12.2 逆向生成的《模块行为规约（Build Brief）》
- `rust/installer/`：原生 Win32 GUI 安装/卸载程序源码
- `rust/c_ref/`、`rust/coodesker-spec-rs/`、`rust/coodesk-native-abi/`：C 对照参考、`rust-anything` C ABI 桥接层与 MSVC 字节级差分测试基准

## 从源码构建

```powershell
# 运行测试与检查
cargo test
cargo clippy --all-targets -- -D warnings

# 构建独立免运行库版本
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --bin rust-coodesk --target-dir target\dist-build

# 构建安装向导
cargo build --release --manifest-path rust\installer\Cargo.toml
```
