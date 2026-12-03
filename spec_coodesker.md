# Coodesker x64 逆向分析报告与模块行为规约（Build Brief）

> **目标程序**：`D:\coodesker2.1.0.0_x64\coodesker\coodesker-x64.exe`（SHA-256：`132cbc8556d71ddb9f23c01249bf404e20421debb15e60c3eacf79106c412ccb`，大小：`5,459,224` 字节）  
> **同伴模块**：`D:\coodesker2.1.0.0_x64\coodesker\Native-x64.dll`（大小：`462,616` 字节）  
> **分析引擎与范围声明**：本报告由 `rea@7.0.0` 调用本地 **Ghidra 12.2** 引擎（`JDK 25.0.1`）结合 REA 原生 PE/安全/资源 取证工具联合生成，所有函数边界、调用链、C 反编译伪代码及 API 签名均具独立 `evidence_id` 索引，且已归档离线快照（`exe_ghidra_snapshot.json` / `nat_ghidra_snapshot.json`）。本阶段未进行动态调试或网络抓包，因此仍将动态运行时协议与部分服务端响应列为「推测/未知点」。

---

## 一、边界与入口定位

### 1.1 二进制映像结构边界（REA PE + Ghidra 12.2）
- **格式与架构**：PE32+ (AMD64 / `0x8664`)，64 位小端序，`ImageBase = 0x140000000`，Windows GUI 子系统（`Subsystem = 2`）。
- **Ghidra 段划分**（`ev_5be2d19b1311a8df43f89665be6118f864a76eea5a14f61d2b53865e969e3122`）与 **PE 节区物理边界**（`ev_74debd44f8186f6507ac129d8369f1e9cfa8b2ccb8c6e583428b4cb8a85b04f1`）：
  | 节区 | 虚拟地址区间 | 文件偏移 | 原始大小 | 核心内容 |
  | :--- | :--- | :--- | :--- | :--- |
  | `Headers` | `0x140000000..0x140000400` | `0` | `1,024` | PE32+ 头与节表 |
  | `.text` | `0x140001000..0x14035f000` | `1,024` | `3,529,728` | 核心业务、Duilib、JsonCpp、libcurl、OpenSSL、Blowfish |
  | `.rdata` | `0x14035f000..0x140470000` | `3,530,752` | `1,115,648` | 字符串、IAT、Blowfish 初始 P/S 表 (`0x140470110`/`0x140470160`) |
  | `.data` | `0x140470000..0x140495000` | `4,646,400` | `84,992` | 全局状态、SecurityCookie (`0x140471958`)、`Native-x64.dll` 句柄 (`0x140485540`) |
  | `.pdata` | `0x140495000..0x1404b9000` | `4,731,392` | `146,432` | `12,174` 条函数展开边界（`8,671` 主函数 + `3,503` chained 条目） |
  | `.rsrc` | `0x1404b9000..0x140539000` | `4,877,824` | `520,704` | 资源目录（加密皮肤包 `UI/129/2052`、`RT_ICON`、`VERSION`、`MANIFEST`） |
  | `.reloc` | `0x140539000..0x140543000` | `5,398,528` | `39,424` | ASLR 基址重定位 |
  | Overlay | — | `5,437,952` | `21,272` | Authenticode PKCS#7 签名表（`Beijing Coodesker Technology Co., Ltd.`） |
- **安全加固特征**（`ev_c579493342ea85a605f4e292783bf446bb365ac704a5da08348d319e5ac59aa5`）：启用 `DYNAMIC_BASE`、`HIGH_ENTROPY_VA`、`NX_COMPAT`、`IMAGE_GUARD_CF_INSTRUMENTED`；未启用 `FORCE_INTEGRITY`；PDB 路径泄露 `E:\Tools\Future\coodesker\bin\coodesker-x64.pdb`（`ev_aba99476d2e59fb9e439ee63692e472fce2c2e397baf7796aab96065b7127a42`）。

### 1.2 核心入口与调用链（Ghidra 伪代码实证）
1. **CRT 引导链**：
   - `entry` (`0x1401f1f3c`) -> `__security_init_cookie()` -> `__scrt_common_main_seh()` (`0x1401f1dc8`)。
   - `__scrt_common_main_seh` 获取 `wWinMain` 命令行 `_get_wide_winmain_command_line()` 与显示模式 `__scrt_get_show_window_mode()` 后调用 **`FUN_1400f8f40(&IMAGE_DOS_HEADER_140000000, 0, uVar7, uVar4)`**。
2. **`wWinMain` 入口 (`FUN_1400f8f40`, `0x1400f8f40`)**：
   - `CoInitialize(NULL)` -> `DefWindowProcW(NULL, 0, 0, 0)` -> `InitCommonControlsEx({8, 0x404})`
   - 预初始化：`FUN_1400f8c70(&DAT_140485110, 0, hInstance, 0)`
   - 进入主运行器：**`FUN_140123a10(&DAT_140485110, lpCmdLine, nShowCmd)`**
   - 退出收尾：`thunk_FUN_1402c52f0()` (`FUN_1400f8d60`) -> `CoUninitialize()`。
3. **主运行器 `FUN_140123a10` (`0x140123a10`) 四阶段调用链**：
   - **Stage A — CLI 解析**：`CommandLineToArgvW(GetCommandLineW())` -> `getopt_w(..., L"f::w::t::p::d::s::")` (`0x1401d39b0`) 填充运行时配置对象的 `[0xb8 .. 0x158]` 字段。
   - **Stage B — 命令行/服务模式快捷分流** (`FUN_1401231f0`)：通过 `_wcsicmp` 处理 `createSchedulerTask`、`deleteSchedulerTask`、`instService`、`uninstService`、`service`（调用 `0x14010fc60` `StartServiceCtrlDispatcherW`）、`startService`、`activate`、`deactivate`；命中任一子命令即执行后直接退出进程。
   - **Stage C — 权限/计划任务拉起** (`FUN_1401235b0`)：检查权限状态（`0x1401cff40` / `0x1401d3a20`），必要时拼装 `-tlimited` 与 `-s"<user>"` 触发任务拉起（`FUN_1401d0230`）或检测 `-fschedule`。
   - **Stage D — GUI 单实例与桌面生命周期** (`FUN_140122ce0`)：
     1. 创建互斥体 `Local\{7ACB02D0-75EA-4DE0-A03B-F8D46C28BC5B}`，若 `GetLastError() == 0xb7` (`ERROR_ALREADY_EXISTS`) 返回 `0` 退出；
     2. 初始化日志/崩溃处理器（`STRID_DESK_CRASH_CAPTION` / `STRID_DESK_CRASH_TEXT`）；
     3. `FUN_140122080` 以口令 `"LoadLibrary"` 解压内嵌资源 `UI/129/2052`，挂载 `lang\` 与 `themes\default`；
     4. 通过 `RtlGetNtVersionNumbers` 与 `LoadLibraryExW(L"uxtheme.dll", ...)` 动态加载序数 `0x87`, `0x84`, `0x85`, `"SetWindowTheme"`, `0x88`, `0x68` 适配系统暗黑模式；
     5. 返回 `AppMainLoop` 后进入消息泵循环（`PeekMessageW` / `GetMessageW` / `TranslateMessage` / `DispatchMessageW`）。
4. **核心功能子链**：
   - **Explorer 桌面 Hook 链**：
     - 主控加载：`FUN_140196830` (`coodesker-x64.exe`) 检查 `Native-x64.dll` 存在 -> `LoadLibraryW` 存入全局 `DAT_140485540` -> `GetProcAddress("Start")` 并调用 -> 上报 `"startup"` 遥测；卸载函数 `FUN_1401967c0` 上报 `"shutdown"` -> 调用 `"Stop"` -> `FreeLibrary`。
     - Hook 注入：`Native-x64.dll!Start` (`0x180010fb0`) 查找 `L"Progman"` 窗所属线程 -> `SetWindowsHookExW(3 /*WH_GETMESSAGE*/, LAB_180010f90, hModule, tid)` -> `PostMessageW(Progman, 0, 0, 0)`；`Stop` (`0x180011060`) 执行 `UnhookWindowsHookEx` + `PostMessageW`。
     - 跨进程数据通道：`Native-x64.dll!Read` (`0x1800110c0`) 与 `Write` (`0x1800110f0`) 均直接通过 `FUN_18001cc40` 对全局共享缓冲区 `DAT_18005d010` 进行固定 **`0xa788`（`42,888` 字节）** 内存拷贝。
   - **配置/缓存加解密链**：
     - 读取：`FUN_140185590`（`desk.cache` / `mirror.cache`）-> `FUN_140108330(path, jsonOut, "FindWindow")` -> `FUN_140104390` (`Blowfish_InitKey`) -> `FUN_140104170` (`Blowfish_Decode`) -> `FUN_1401e6bd0` (JsonCpp Reader)。
     - 写出：`FUN_1401868e0`（`desk.backup` 导出）-> `FUN_140108790(path, jsonIn, key)` -> `FUN_1401ec9e0` (JsonCpp Writer) -> `FUN_140104380` (`GetOutputLength`) -> `FUN_140104230` (`Blowfish_Encode`) -> `FUN_1401d1c30` 写盘。
   - **图标文本排版与截断链**：
     - 文本绘制 `FUN_1400e8e80`：使用 `GdipStringFormatGetGenericTypographic` + `GdipCloneStringFormat`，按标志位配置 `GdipSetStringFormatTrimming(..., 3 /*StringTrimmingEllipsisCharacter*/)` 与 `GdipSetStringFormatFlags(..., LineLimit(0x2000) | NoWrap(0x1000) | NoClip(0x4000))`，`GdipCreateFontFromLogfontA` 失败时通过 `AlphaBlend` 回退 GDI 位图；
     - 文本尺寸测量 `FUN_1400e95b0`：使用 `GdipMeasureString` 计算文本矩形，GDI+ 失败时回退 `DrawTextW(..., DT_CALCRECT /*0x400*/)`。

### 1.3 外部依赖与 I/O 边界
- **主程序导入库**（`ev_3e5ca5dd...`，24 个 DLL，imphash `ad0c2549ff2ff23a88d75ee72c25b60b`）：`KERNEL32`(179)、`USER32`(133)、`gdiplus`(122)、`ADVAPI32`(50)、`GDI32`(35)、`WS2_32`(34)、`SHELL32`(29)、`SHLWAPI`(19)、`CRYPT32`(18)、`WLDAP32`(18)、`ole32`(17)、`COMCTL32`(6)、`OLEAUT32`(4)、`WINMM`(4)、`WTSAPI32`(4)、`VERSION`(3)、`IMM32`(3)、`USERENV`(3)、`COMDLG32`(2)、`msi`(2)、`MSIMG32`(1)、`IPHLPAPI`(1)、`bcrypt`(1)、`Normaliz`(1)。无延迟导入。
- **`Native-x64.dll` 导入库**（`ev_755dd306...`）：`KERNEL32`(107)、`USER32`(35)、`gdiplus`(17)、`GDI32`(5)、`SHELL32`(5)、`SHLWAPI`(2)、`ole32`(1)。
- **文件、注册表与网络/IPC 边界**：
  - 本地磁盘：`desk.cache`、`mirror.cache`、`quick.cache`、`desk.backup`、`%s\layout\%s.backup`、`coodesker_*.dmp`。
  - 注册表：`Software\Coodesker\{setting,update}`、`Software\Microsoft\Windows\CurrentVersion\Run`、`...\Explorer\HideDesktopIcons\NewStartPanel`、`...\Shell\Bags\1\Desktop`、`Control Panel\Desktop`、`Control Panel\Personalization\Desktop Slideshow`。
  - 网络端点：`https://api.coodesker.com/License/Activate/{Register2,Unregister2,RegisterStore,UnregisterStore}`、`https://%s/coodesker-desktop/release2.json`、`https://www.google-analytics.com/g/collect?%s`。
  - IPC / 共享边界：互斥体 `Local\{7ACB02D0-75EA-4DE0-A03B-F8D46C28BC5B}`、Windows 服务控制接口、窗口消息（`TaskbarCreated` / `WM_SETTINGCHANGE` / `SetWinEventHook`）、`Native-x64.dll` 共享节区 `DAT_18005d010` (`42,888` B) 与 `WH_GETMESSAGE` 线程钩子。

---

## 二、证据链（Evidence Ledger）

### 2.1 REA + Ghidra 12.2 核心 Evidence ID 台账
| 证据 ID | 工具 / 操作 | 核心证实内容 |
| :--- | :--- | :--- |
| `ev_d58db7b541f7a363d54b573961fec50db9ca8deb36045ed6de41725105f0549b` | `inspect_desktop_application` | 目录组件清单（仅 `coodesker-x64.exe` + `Native-x64.dll`），原生 x64 PE |
| `ev_5be2d19b1311a8df43f89665be6118f864a76eea5a14f61d2b53865e969e3122` | `binary_overview` (Ghidra 12.2) | EXE 内存段分布（`.text` `0x140001000` .. `.reloc` `0x140543000`） |
| `ev_c907a4a1fa45657cf6da78a46da16c3aa4d1f9c37c5323943d574a2415106e24` | `batch_decompile` (Ghidra 12.2) | 22 个核心入口/加密/UI/Hook 加载函数的完整 C 反编译伪代码 |
| `ev_1179fc70aeec96b3bc5dd15f871e3e5ce7d8d0cfc3b9e10dfd53e5bc65236d1e` / `ev_250f17ec...` | `analyze_function` / `inspect_native_api` | `wWinMain` (`0x1400f8f40`) 调用约定、13 个调用目标与参数边界 |
| `ev_f8f88ad2528c958853fe60a318433e55b85dd3e23f48aa0a9099244b6994f364` / `ev_673d342e...` | `analyze_function` / `inspect_native_api` | 主运行器 `0x140123a10`（41 个调用目标，含 `getopt_w` 与消息循环） |
| `ev_412bc72a384dc8ba49a3a9c363b2293c7cfc7c0a41b2faf307800dd8fc21b4f8` / `ev_da349b8b...` | `analyze_function` / `inspect_native_api` | 解密读取 `0x140108330`（18 个子调用，含 Blowfish 与 JsonCpp Reader） |
| `ev_d1859fbf26876dcf1f795226f25aa92ac9ac042db8a031083eb3e62423641456` / `ev_e61c15fd...` | `analyze_function` / `inspect_native_api` | 加密写入 `0x140108790`（20 个子调用，含 `SHCreateDirectory` 与 JsonCpp Writer） |
| `ev_3aacfeada119eb02259d8d8decf7cd3317a4991c08f6da22f7f3abb8d93ae2eb` / `ev_9a06e8da...` | `analyze_function` / `inspect_native_api` | `Native-x64.dll` 动态加载器 `0x140196830` |
| `ev_21bb05f3e33213b51dad6ffffe7dc00da358cc97af05c86abe327f8baa832d28` / `ev_7ff945ef...` | `analyze_function` / `inspect_native_api` | GDI+ 文本绘制 `0x1400e8e80`（24 个调用引用，LineLimit & EllipsisCharacter） |
| `ev_c79bb03e074d57f560d25c2059c9377da50d31a31776b2fb7eef7fea86c9cbfb` / `ev_40b872dc...` | `analyze_function` / `inspect_native_api` | 文本宽度/高度测量 `0x1400e95b0`（17 个调用引用，`GdipMeasureString` / `DrawTextW`） |
| `ev_8767762d98bcc2586114d670ce7836d538784c13ec9a69baeeefee1b8502e07c` | `batch_decompile` (`Native-x64.dll`) | 导出函数 `Start`/`Stop`/`Read`/`Write` 及 `0x18001cc40` 伪代码 |
| `ev_b0330bb7...` / `ev_c079eade...` / `ev_b8d881f3...` / `ev_1bd376a3...` / `ev_440ad83c...` | `analyze_function` (`Native-x64.dll`) | `Start`/`Stop`/`Read`/`Write`/`0x18001cc40` 详细边界与引用证明 |
| `ev_cb20b712bfe126671e939fc8b36122eb006020b685449ad23c856b93f1bf832e` | `inspect_pe_resources` | 内嵌 `UI/129/2052` 资源（偏移 `4,879,104`，长 `165,628` B） |

### 2.2 行为结论明细（「已证实事实」与「推测/未知点」）

1. **[已证实事实] 入口链与多模式命令行调度**
   - **证据**：`0x1401f1dc8` (`__scrt_common_main_seh`) 末段调用 `FUN_1400f8f40`；`FUN_140123a10` 中 `getopt_w(argc, hMem, L"f::w::t::p::d::s::")`，并经 `FUN_1401231f0` 严格匹配 8 个无横杠动作词：
     ```c
     if (_wcsicmp(pwVar3, L"createSchedulerTask") == 0) { FUN_1401cd660(L"Coodesker", exe, L"-fschedule", L"Coodesker"); }
     else if (_wcsicmp(pwVar3, L"deleteSchedulerTask") == 0) { ... }
     else if (_wcsicmp(pwVar3, L"instService") == 0) { ... }
     else if (_wcsicmp(pwVar3, L"uninstService") == 0) { ... }
     else if (_wcsicmp(pwVar3, L"service") == 0) { FUN_14010fc60(); }
     else if (_wcsicmp(pwVar3, L"startService") == 0) { ... }
     else if (_wcsicmp(pwVar3, L"activate") == 0) { FUN_1401163d0(); }
     else if (_wcsicmp(pwVar3, L"deactivate") == 0) { FUN_140117280(); }
     ```
2. **[已证实事实] 图标长名称渲染与测量规则**
   - **证据**：Ghidra 伪代码 `FUN_1400e8e80` (`0x1400e8e80`) 显示其直接以位标志控制 GDI+ `StringFormat`：
     - `(param_6 >> 0xf & 1) != 0` (`DT_END_ELLIPSIS = 0x8000`) -> `GdipSetStringFormatTrimming(fmt, 3)` (`StringTrimmingEllipsisCharacter`)；
     - `(param_6 & 0x20) != 0` (`DT_SINGLELINE`) -> `StringFormatFlagsNoWrap (0x1000)`；
     - `(param_6 & 0x100) != 0` (`DT_NOCLIP`) -> `StringFormatFlagsNoClip (0x4000)`；
     - `param_8 != '\0'` -> 叠加 `StringFormatFlagsLineLimit (0x2000)`，防止最后一行文字被垂直截半；
     - `FUN_1400e95b0` 先以 `GdipMeasureString` 计算尺寸，仅在字体回退场景使用 `DrawTextW(..., DT_CALCRECT)`。
3. **[已证实事实] `Native-x64.dll` 跨进程挂钩与无锁共享内存通道**
   - **证据**：`ev_8767762d...` 与 `ev_440ad83c...` 伪代码完全实锤：
     - `Start()` (`0x180010fb0`) 定位 `"Progman"` 线程并以 `idHook = 3` (`WH_GETMESSAGE`) 注册 `LAB_180010f90`（`CallNextHookEx` 转发链），随后向 `Progman` 投递空消息唤醒装载；
     - `Read(void* dst)` (`0x1800110c0`) 与 `Write(void* src)` (`0x1800110f0`) 均以固定大小 `0xa788`（`42,888` 字节）在入参和静态共享数据块 `DAT_18005d010` 之间执行 `FUN_18001cc40`（MSVC 内联 `memcpy`）。
4. **[已证实事实] Blowfish-LE ECB 加密存储与明文回退行为**
   - **证据**：
     - `FUN_140104390` (`0x140104390`) 从 `.rdata` (`0x140470110` / `0x140470160`) 拷贝 π 常量，用 **大端循环 32-bit 密钥词** 异或 `P[0..17]`；
     - `FUN_140104230` (`0x140104230`) 计算 `uVar10 = ((param_4 & 7) != 0) ? (param_4 - (param_4 & 7)) + 8 : param_4`，尾块未满 8 字节填 `0x00`；`FUN_140104170` 按 `((lSize - 1) >> 3) + 1` 块循环解密，均调用块核心 `FUN_1401038f0`（直接从 `dword ptr [rdx]` 小端读入/写回 `u32`）；
     - `FUN_140108330` / `FUN_140108790` 中明确存在 `if (param_3 != 0)` 判断：传入 `NULL` 密钥时不经加密/解密直接解析或写出明文 JSON；而 `desk.cache` / `mirror.cache` 传入 `"FindWindow"`，`desk.backup` 导出传入 `"ShellExecute"`。
5. **[推测 / 未知点]**
   - **推测**：主程序导出的 11 个 `getopt` 符号系三方 getopt 编译保留，内部未通过 `GetProcAddress` 自身导出调用，属于编译产物冗余。
   - **未知点 1（`DAT_18005d010` 结构字段与 Explorer Hook 内部消息）**：已通过 Ghidra 证实 `DAT_18005d010` 为 `42,888` 字节共享缓冲，且 `LAB_180010f90` 为钩子入口，但 `42,888` 字节内部具体各偏移字段含义及 `explorer.exe` 加载 `Native-x64.dll` 后 `DllMain` 挂钩点（`0x180010f9f` 未解析跳转表与 `DllMain` 内部分支）需另行分析 `Native-x64.dll` 入口点或运行时采集。
   - **未知点 2（远端许可与遥测网络响应 Schema）**：`api.coodesker.com` 与 `release2.json` 响应体结构及服务端校验行为需在动态运行时抓包观测。

---

## 三、数据契约与状态流转

### 3.1 命令行与单实例契约
- **CLI 字符集与模板**：UTF-16LE（`GetCommandLineW` / `CommandLineToArgvW`），`getopt_w` 模式串 `L"f::w::t::p::d::s::"`；独立子命令支持不区分大小写的 `createSchedulerTask`、`deleteSchedulerTask`、`instService`、`uninstService`、`service`、`startService`、`activate`、`deactivate`。
- **互斥体契约**：命名对象 `Local\{7ACB02D0-75EA-4DE0-A03B-F8D46C28BC5B}`（初始拥有 `bInitialOwner = TRUE`），若 `GetLastError() == 0xb7` (`ERROR_ALREADY_EXISTS`) 则 `FUN_140122ce0` 立即返回 `0` 并中止 GUI 初始化。

### 3.2 缓存/备份文件加密数据契约（`FUN_140108330` / `FUN_140108790` / `FUN_140104170..0x140104390`）
- **文件读写契约**：
  - 输入路径为 `wchar_t*`（非空且长度 `> 0`），经 `FUN_1401d1b60` 转换为字节流读写；写路径先经 `PathRemoveFileSpecW` + `PathFileExistsW` 检查父目录，不存在时调用 `SHELL32!SHCreateDirectory` 自动创建。
  - 密钥 `key: Option<&[u8]>`：`desk.cache` 与 `mirror.cache` 固定传 `"FindWindow"`（10 B）；手动导出 `desk.backup` 传 `"ShellExecute"`（12 B）；传入 `NULL` (`None`) 时退化为纯明文 JSON。
- **Blowfish-LE ECB 算法契约**：
  - 密钥扩展（`0x140104390`）：`key` 字节按 **大端（Big-Endian `u32`）** 轮转拼接并与 `P[0..17]` 异或；
  - 加解密分块（`0x1401038f0` / `0x140103d30`）：每个 8 字节块读取为两个 **小端序（Little-Endian `u32`）** `(xl, xr)` 执行 16 轮 Feistel 变换后写回内存；
  - 长度对齐与 Zero-Padding（`0x140104230` / `0x140104380`）：`aligned_len(n) = (n & 7) == 0 ? n : ((n - (n & 7)) + 8)`，末尾不足 8 字节补 `0x00`；`n == 0` 直接返回 `0`。
  - 错误边界：`FUN_140108790` 会校验实际加密输出长度 `Encode(...) == GetOutputLength(...)`，若不等立即释放缓冲并返回 `0`（不写盘）；`FUN_140108330` 读取 `0` 字节文件或 JsonCpp 解析失败返回 `0`。

### 3.3 `Native-x64.dll` 跨进程通讯契约
- **`Read(void* dst) -> BOOL` (`0x1800110c0`) / `Write(const void* src) -> BOOL` (`0x1800110f0`)**：
  - 调用约定：`__fastcall`（`RCX` 传入调用方缓冲首地址）；
  - 缓冲尺寸契约：固定 `0xa788`（`42,888` 字节）单块覆盖式内存拷贝（无锁，无版本头校验，若入参为 `NULL` 则静默忽略但仍返回 `1`）。

### 3.4 状态流转图（Ghidra 伪代码实证版）
```text
[entry 0x1401f1f3c] -> [__scrt_common_main_seh 0x1401f1dc8] -> [wWinMain 0x1400f8f40]
                                                                       │
                                                                       ▼
                                                            [AppMainLoop 0x140123a10]
      ┌── getopt_w("f::w::t::p::d::s::") ──────────────────────────────┤
      ├─► FUN_1401231f0 (服务/任务/激活子命令?) ──[命中返回1]──────────► 退出
      ├─► FUN_1401235b0 (需受限/计划任务拉起?)  ──[命中返回1]──────────► 退出
      └─► FUN_140122ce0 (GUI 主模式初始化)
             ├─ CreateMutexW("Local\{7ACB02D0-...}") == ALREADY_EXISTS ─► 返回0退出
             ├─ FUN_140122080: UI/129/2052 + "LoadLibrary" 解包 UI XML/INI
             ├─ FUN_140185590: 读 desk.cache & mirror.cache ("FindWindow") -> JsonCpp
             ├─ FUN_140196830: LoadLibraryW("Native-x64.dll") -> Start() -> Hook Progman
             └─ MsgLoop (GetMessageW/DispatchMessageW) ─► 退出: FUN_1401967c0(Stop) -> FreeLibrary
```

---

## 四、可重放测试用例（供后续迁移校验）

以下用例基于 Ghidra `0x140104170..0x140104390` 伪代码与本机真实 `desk.cache` 交叉验证，使用密钥 `b"FindWindow"`：

| 用例 ID | 场景与边界类型 | 输入数据 (Input) | 预期输出与行为 (Expected Output) |
| :--- | :--- | :--- | :--- |
| **TC-01** | **正常整块边界** (`len % 8 == 0`，无 Zero-Padding) | `Encode(key=b"FindWindow", in=b'{"ok":1}')` (`len=8`) | 返回长度 `8`，密文 Hex = `23843fa27f982430`；反向 `Decode` 精确还原 `b'{"ok":1}'` |
| **TC-02** | **非 8 倍数短块边界** (`Zero-Padding` 补 1 个 `0x00`) | `Encode(key=b"FindWindow", in=b'{"a":1}')` (`len=7`) | 返回长度 `8`，密文 Hex = `707f0c2d6c8a1041`；`Decode` 字节流为 `b'{"a":1}\x00'`，剥离末尾 `\0` 后 JSON 解析成功 |
| **TC-03** | **多块布局 JSON** (`len=12` 对齐到 `16`，补 4 个 `0x00`) | `Encode(key=b"FindWindow", in=b'{"fence":[]}')` | 返回长度 `16`，密文 Hex = `90eb3651bf30f76497b22f78315fbc4c`；`Decode` 裁剪 `\0` 后得 `"fence": []` |
| **TC-04** | **极端边界：零长度与对齐长度函数** (`0x140104380` & `0x140104170`) | `GetOutputLength(0/1/8/9)`、`Decode(b"")`、`ReadAndDecrypt(NULL, ...)` | 对齐长度输出 `0, 8, 8, 16`；`Decode(b"")` 直接返回空；`ReadAndDecrypt` 遇到空路径或 `0` 字节文件返回 `false(0)` |
| **TC-05** | **真实磁盘缓存文件验证** (`desk.cache`, `54,400` B) | 首 16B 密文 `96c295539516da25aef3e54187d2ba36` + 密钥 `b"FindWindow"` | 首 16B 解密输出 `b'{\n\t"fence" : \n\t[\n'`；全文件解密末尾为 `b']\n\t\t}\n\t]\n}\x00\x00\x00\x00'` |

---

## 五、模块行为规约（Build Brief）

> **重构原则**：在 Rust 目标程序中复现全部用户可观测契约（数据存储兼容、桌面整理逻辑、CLI/生命周期管理、长文件名渲染），同时彻底消除原版通过 `Native-x64.dll` 向 `explorer.exe` 注入 `WH_GETMESSAGE` 钩子与共享无锁内存导致的系统不稳定问题。

1. **加密配置与布局兼容性模块 (`config_crypto_store`)**
   - **算法契约**：实现与 `0x140104390`/`0x140104170`/`0x140104230` 完全一致的 **Blowfish-LE ECB** 编解码器（大端组装密钥词 XOR `P[0..17]` + 小端 `u32` 读写 64-bit 数据块 + 8 字节边界 Zero-Padding）。
   - **密钥策略**：读取原生缓存 `desk.cache` / `mirror.cache` / 自动备份 `*.backup` 优先使用 `b"FindWindow"`；导入用户通过界面导出的 `desk.backup` / `*.backup` 时若 `b"FindWindow"` 解析 JSON 失败，则回退尝试 `b"ShellExecute"` 与明文 UTF-8 JSON（对应 `0x140108330` `param_3 == NULL` 分支）。
2. **桌面宿主与非注入替代模块 (`desktop_host_adapter`)**
   - **原版机制淘汰声明**：原版由 `0x140196830` 加载 `Native-x64.dll`、`Start` (`0x180010fb0`) 向 `Progman` 安装 `WH_GETMESSAGE` Hook 并以 `42,888` 字节共享节区 `DAT_18005d010` 通信。Windows 11 24H2 下该路径与 `WorkerW` 重构冲突易致闪退。
   - **重构强制约束**：禁止任何跨进程注入或 `SetWindowsHookExW(WH_GETMESSAGE)`；改用只读句柄探测（`Progman` / `WorkerW` / `SHELLDLL_DefView` / `SysListView32`）、进程外事件钩子 `SetWinEventHook(WINEVENT_OUTOFCONTEXT)`（对应 `0x140196d50` 第 `885` 行思路）及 `SetWindowPos(HWND_BOTTOM)` 维持桌面分层窗口层级。
3. **文本测量与长文件名截断模块 (`gdi_text_layout`)**
   - **规范来源**：严格复现 `FUN_1400e8e80` / `FUN_1400e95b0` 的核心 GDI+ 开关策略——多行标签必须开启 `StringFormatFlagsLineLimit (0x2000)` 与 `StringTrimmingEllipsisCharacter (3)` 以杜绝末行被底边腰斩，同时通过 `GdipMeasureString` 动态测量文本高度以支持单选展开全名。
4. **进程生命周期与 CLI 引导模块 (`app_lifecycle`)**
   - **单实例互斥**：保留单实例互斥检查语义（与原版 `0x140122ce0` 对应）；
   - **资源解包与自启动**：不再依赖外置加密 ZIP（`UI/129/2052` 口令 `"LoadLibrary"`）与 Windows 服务注入拉起（`createSchedulerTask` / `instService`），改用用户级轻量自启动配置与直接命令行参数（如 `--restore-coodesker`）实现一键布局迁移。
