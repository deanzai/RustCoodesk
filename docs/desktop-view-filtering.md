# 保留文件原路径的桌面分组

2026-12-15 完成隔离实验和原路径分组改造。下方接口实验只对 Explorer 原生桌面查询接口。运行版会在自绘图层就绪后切换原生图标可见性。

## 当前实现

- [逻辑分组](../src/desktop/logical.rs) 使用完整路径区分来源。配置版本 6 同时记录桌面项目的卷、文件索引和创建时间。对同一桌面扫描中可以唯一匹配的改名更新引用。跨盘移动、外部引用失效或多个硬链接无法唯一识别时，不猜测新路径。
- [桌面窗口](../src/app.rs) 保留 DirectWrite，按分组索引绘制盒子。未分组文件及系统对象使用额外的透明图层，优先放在主屏可用区域。图层不写入用户布局。显示位置不保证和 Explorer 原始图标网格一致。关闭盒子可使用原生桌面。
- [可见性守护](../src/desktop/visibility.rs) 在主程序隐藏原生图标前启动。主进程终止后，守护进程按启动时的状态恢复原生图标。若同时结束所有相关进程，守护进程也无法恢复。
- 旧进程正常退出时会执行旧版归位。若仍有残留，新版在配置目录的 `migration` 子目录保存计划及已有配置，使用 `config.restore.json` 记录未完成的归位。冲突时保留原有目标文件，计划生成后遇到新冲突将暂停。请处理冲突或权限后重启，不要直接删除恢复清单。
- 退回旧版前请正常退出新版，配套恢复旧版配置。旧版本不理解新格式的完整路径引用。

## 结论

文件留在原目录，盒子按成员集合显示图标，在本机可以实现。关键限制在于系统桌面也会显示这些文件。自建视图上的过滤器只影响该视图，不能直接消除原生桌面的重复图标。

## Coodesker 2.2.2.6 x64 的静态证据

使用 craft-anything-cli 检查 Native-x64.dll。下表使用相对于模块基址的 RVA，地址只适用于本次样本。

| RVA | 观测 |
| --- | --- |
| `0x25CF07` | 查找 `SysListView32 / FolderView`，并在不同分支调用 SetParent 和 SetWindowPos 管理自有窗口。 |
| `0x264E10` | 创建 CLSID_ExplorerBrowser，查询 IFolderFilterSite，随后在 `0x264FA0` 调用 SetFilter。 |
| `0x266150` | 过滤器的 ShouldShow 遍历成员列表，调用 IShellFolder::CompareIDs 比较子项目标识。命中返回 S_OK，未命中返回 S_FALSE。 |
| `0x1B0DA0` | 此处的 MoveFileExW 与 .tmp、FlushFileBuffers、ReplaceFileW 相邻，不能据此认定收纳动作移动了用户文件。 |

这些证据能确认原版存在按成员过滤的实现。尚未追踪原版运行时每种拖放和整理操作，也未确定所有盒子都走相同分支。

## 可复现实验

1. 在 STA 中创建隐藏父窗口，通过 CLSID_ExplorerBrowser 创建 [IExplorerBrowser](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-iexplorerbrowser)，禁用导航历史和视图状态持久化。
2. 向浏览器查询 IFolderFilterSite，通过 [SetFilter](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifolderfiltersite-setfilter) 注册过滤器。在 [ShouldShow](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ifolderfilter-shouldshow) 中只允许选中项目通过。使用 IFolderView::ItemCount 统计刷新后的项目。
3. 测试临时目录内两个文件，仅允许一个文件时显示 1 个。清空过滤器并刷新后显示 2 个，原文件仍在原目录。
4. 自建视图导航到 CSIDL_DESKTOP。全部过滤时显示 0 个，取消过滤时显示 16 个。取得其中一个子 PIDL，按 CompareIDs 匹配后只显示 1 个。数量是本机快照。
5. 通过 IShellWindows 获取真实桌面的活动 IShellView。只读 QueryInterface 查询 IFolderView2 成功，查询 IFolderFilterSite 返回 `0x80004002`（E_NOINTERFACE）。未向系统桌面设置过滤器，也未修改图标位置。其他系统版本需要复测。

## 设计与后续验收范围

- **对象身份**。目前 `src/app.rs` 的 reload_all_views 只从 in_cabinet 生成整理盒子数据。先改为从个人桌面、公共桌面和迁移中的 Cabinet 建立索引。成员记录包含来源和相对路径，额外记录卷与文件 ID 用于跟踪重命名。虚拟图标使用 Shell 解析名。不要把进程内的 PIDL 指针持久化。
- **分组规则**。现有 DirectWrite 盒子直接绘制索引中的成员即可。加入、移出、解散和跨盒子拖拽只变更成员关系。映射文件夹的真实文件操作要与逻辑分组区分。外部路径拖入时明确引用语义。同名快捷方式可合并显示，但须保存两条来源记录。
- **避免双份显示**。先做可关闭的预览，保持系统桌面可见。完整模式需先准备未分组图标视图，验证系统图标、右键、键盘操作、框选、拖放、Win+D、多屏与 DPI，再隐藏原生图标层。记录用户原本的可见状态，独立恢复进程应能在应用崩溃时还原。Explorer 重启后要重新定位宿主。避免依赖向屏幕外挪图标或修改文件隐藏属性。
- **一次性迁移**。先备份配置与来源清单。旧版已经移入 Cabinet 的文件仍需归位一次。遇同名文件不得覆盖，记录实际目标路径。只在归位和清单校验均成功后切换模式，部分失败保留原记录以便重试。退出和卸载流程应按存储模式处理。

验收时对个人与公共桌面同时采集相对路径、文件 ID、快捷方式哈希及文件系统变更。覆盖自动整理、手动拖入、跨盒子移动、移出、重启、异常退出、切换显示器和卸载。完成迁移后，纯分组操作不应产生文件移动、改名或属性修改。
