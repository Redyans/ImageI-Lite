# Image I Lite 源码维护指南

从 [WinTool 开发规则](../../AGENTS.md) 和 [项目 README](../README.md) 开始。本文按改动场景定位代码。构建、发布、操作说明和 EXE 校验信息统一维护在项目 README，避免两处记录不同版本。

## 按功能找代码

| 要改的功能 | 首先查看 | 关联位置 |
| --- | --- | --- |
| 启动参数、窗口、文件关联 | [main.rs](main.rs) 的 `main`、`register_associations`、`unregister_associations` | `IMAGE_EXTENSIONS` 也用于打开对话框、目录扫描和拖放过滤 |
| 中文菜单、标题栏、设置页、关于窗口、快捷键 | [ui.rs](ui.rs) 的 `title`、`settings_window`、`about_window`、`toolbar`、`keys`、`configure_style` | 深浅主题色统一通过 `Palette`；同步菜单提示、帮助文案和窄窗口下的快捷键入口 |
| 多图布局、选中、拖动和取色 | [ui/canvas.rs](ui/canvas.rs) 的 `grid`、`pointer`、`workspace`、`pick` | [main.rs](main.rs) 的 `drop_paths`、`add`、`clear_selected` 管理图片槽位 |
| 缩放、平移、旋转、翻转 | [viewport.rs](viewport.rs) 的 `View` | `apply_view`、`set_channel`、`toggle_sync` 控制同步范围，`tiles::pixel` 将指针反算到源像素 |
| A/B、分割线、差异高亮 | [compare.rs](compare.rs) 的 `Comparison`、`set_mode`、`ensure_diff`、`Difference::region` | `canvas.rs` 的 `overlay_bar`、`paint_overlay`、`side_at` 控制显示、落点和取色对象 |
| 翻图、预读、取消、整图解码 | [main.rs](main.rs) 的 `navigate`、`neighbors`、`poll` 和 [loader.rs](loader.rs) 的 `Queue`、`worker`、`cached` | 调整预读数量时同时检查 `neighbors` 的顺序和 `Loader::prefetch` 的条数限制 |
| 横向缩略图栏 | [ui/canvas.rs](ui/canvas.rs) 的 `workspace_regions`、`thumbnail_indices`、`thumbnail_requests` 和 `thumbnail_strip` | [main.rs](main.rs) 的 `sync_thumbnail_requests`、`clear_thumbnails`、`select_file` 管理请求和纹理。[loader.rs](loader.rs) 的 `cached_thumbnail` 和 `ThumbnailCache` 管理解码与像素缓存 |
| 超大图片和高清块 | [large.rs](large.rs) 的 `open`、`preview`、`Source::region` 和 [tiles.rs](tiles.rs) 的 `Tiles` | BMP、TIFF 在 `large.rs`，PSD、TGA、DDS 在 [asset.rs](asset.rs)，系统解码在 [wic.rs](wic.rs) |
| Explorer 缩略图 | [shell.rs](shell.rs) 的 `configure`、`attach`、`detach` 和 [provider.cpp](../shell/provider.cpp) | 当前用户注册、恢复、按格式跳过第三方处理器。原生 DLL 只做参数检查、转发和位图转换 |
| 空格预览服务 | [quick.cpp](../quick/quick.cpp) 的 `keyboard`、`focusedView`、`Pipeline`、`Preview` | [integration.rs](integration.rs) 管理启停、冲突检测和结果回传，[设置页](ui/integration.rs) 独立控制两项功能 |
| TXT 与目录 | [reader.h](../quick/reader.h)、[reader_view.h](../quick/reader_view.h) | 后台构造受限快照，界面按行索引显示可见内容。过滤器在 [ui/integration.rs](ui/integration.rs) |
| 压缩包 | [archive.h](../quick/archive.h)、[archive_worker.h](../quick/archive_worker.h) | ZIP / ZIP64 和 CAB 直接读目录。其他格式经 [preview.rs](preview.rs) 的内部进程参数进入 `quick_archive_list`。测试见 [archive_tests.cpp](../quick/archive_tests.cpp) |
| 预览解码与进程间通信 | [preview.rs](preview.rs) 的 `dispatch`、`quick_decode`、`decode` 和 [channel.h](../shell/channel.h) | [media.cpp](platform/media.cpp) 提供 WinRT PDF、视频、D2D SVG、系统缓存和隔离解码接口 |
| JXL、JXR、QOI 和 RAW | [formats.rs](formats.rs)、[wic.rs](wic.rs)、[camera.rs](camera.rs) | QOI 走 image，JXL 先尝试 WIC。RAW 首选内嵌 JPEG，保留方向，无法读取时回退 WIC |
| 游戏贴图 | [textures.rs](textures.rs)、[格式映射](textures/formats.rs)、[容器头](textures/headers.rs) | 核对采样块、首面、mip、方向和边界。原始尺寸请求使用 edge 0 |
| 动画 | [animation.rs](animation.rs)、[quick.cpp](../quick/quick.cpp) | 主窗口复用纹理，快速预览保留当前帧与一帧待显示位图。比较模式不播放 |
| Office | [office.rs](office.rs)、[维护说明](office/README.md) | XML 与复合文件只读解析，使用 GDI 绘制内容页。分页和缩放在快速预览端处理 |
| 视频封面 | [video.rs](video.rs)、[原生解码](video/keyframe.cpp)、[MPEG](video/mpeg.rs) | 仅在系统取帧失败时调用。禁止在播放器启动时预先载入媒体组件 |
| 设计稿与工程预览 | [embedded.rs](embedded.rs)、[max.rs](embedded/max.rs)、[scene.rs](embedded/scene.rs) | 内嵌图、同名配图、受限读取和格式测试，禁止执行场景脚本或加载外部引用 |
| 开机启动 | [platform/startup.rs](platform/startup.rs) 的 `status`、`set_enabled` | `ui.rs` 的 `startup_menu` 处理开关和路径修复。`ImageApp::new` 检查旧路径 |
| 主题和配置 | [settings.rs](settings.rs) 的 `ThemeMode`、`Store`、`write_atomic` | `Store` 优先保存 EXE 旁的 JSON，失败时回退 LOCALAPPDATA；`render` 轮询系统颜色并刷新样式和透明网格 |
| 单实例和应用身份 | [platform/instance.rs](platform/instance.rs) 的命名 Mutex | `main.rs` 设置 Windows AppUserModelID 并持有句柄到窗口退出 |
| EXE 身份资源 | [build.rs](../build.rs)、[assets/generate-icon.ps1](../assets/generate-icon.ps1) | build script 嵌入 ICO 与 FileVersion；窗口 RGBA 图标由 `application_icon` 从 PNG 内嵌数据构建 |

当前工程没有引用 WinTool 共享源码包。主题、窗口和启动项实现在本工具内。第二次启动只提示已有实例，当前没有 IPC 将新路径转发到主窗口。提取公共模块前先核对实际复用方，发布版仍须能脱离源码目录运行。

## 一张图片如何显示

1. `main` 收集路径。首帧 `render` 获取显卡纹理上限后处理启动参数。资源管理器拖放由 `workspace` 计算目标格，两条路径都进入 `drop_paths`。文件菜单还会直接调用 `open`。
2. 单图同时发起当前图加载和所在目录扫描。多图由 `compare` 或 `add` 分配 `Slot`。每个格保存路径、通道、视口、请求编号、像素和纹理。`replace` 负责取消旧请求并清理旧图块和差异结果。
3. `Loader` 在后台处理目录、图片、预读和图块。`cached` 按路径、文件长度和修改时间查缓存。命中后复用解码像素，未命中时根据格式、尺寸和显卡上限选择整图或分块。
4. `ImageApp::poll` 处理 `List`、`Preview`、`Image`、`Tile`、`Thumbnail` 事件，按请求编号匹配结果。预览上传后保留请求，最终图到达后才结束请求。连续翻图时要同时取消旧任务并拦截迟到结果。
5. `Tiles::paint` 先绘制底图，根据可见区域收集高清块。`sample` 可优先请求取色所在块。每帧末尾 `finish` 去重、取消移出视口的任务并提交新请求。

## 缩略图栏维护

- `thumbnail_strip_enabled` 检查开关、文件数和单图模式。`thumbnail_hovered` 在底部状态栏 28 和其上方 88 逻辑像素范围内检测悬停。展开时只裁剪主图输入区域，绘制、适应窗口、平移始终使用完整画布。检查菜单、焦点和拖动状态，指针移出窗口应关闭浮层。旧配置没有 `thumbnail_strip` 时按开启处理。
- `thumbnail_center` 只控制滚轮预览位置，`current` 始终指向主图。点击或方向键翻页后重新跟随主图。最多显示 11 张，按中心向两侧安排请求，最后补左右各一张。列表很短时按文件顺序显示，避免重复。
- `thumbnail_window` 保存上次请求的索引序列，避免每帧重排。原图抢占同路径缩略图时要同步删除 `thumbnail_requests` 中的编号并清空窗口索引，下一次布局会按需补发。`hide_thumbnails` 在移出时取消任务、重置预览中心并保留缓存。切换目录、明确关闭开关或进入对比时调用 `clear_thumbnails` 额外释放纹理。失败记录只留在当前窗口内。
- 两个工作线程最多一个处理预读或缩略图。优先复用命中的原图或概览，未命中时走 `large::thumbnail`，最后走 64 MiB 受限回退。长边固定 128，改变尺寸策略时相应修改缓存键。解码缓存按路径、修改时间、长度匹配，上限 16 MiB / 256 项。界面纹理上限 8 MiB / 128 项。内存预算不含解码器临时缓冲和驱动开销。

## 资源管理器和空格预览

1. `preview::dispatch` 在主程序单实例检查之前分派参数。普通主窗口、托盘服务、独立文件预览和按需解码进程各有生命周期。`--quick-listen` 持有独立互斥量，键盘监听和托盘图标都可用后才发布就绪标记。主窗口关闭后服务可继续工作。
2. `shell/build.rs` 单独构建静态 CRT 的 x64 COM DLL，`include_bytes!` 将其编进 EXE。只有用户点击应用才在本地用户目录释放。文件初始化模式需要 `DisableProcessIsolation`，桥接层可能随 Explorer 加载，禁止在 DLL 内解析源文件或执行重型计算。移动路径后重新应用，卸载只恢复仍指向本工具的键。
3. 每个宿主进程提供两个工作槽，争用最多等待 1.8 秒。匿名映射只携带受限路径、页码、曝光、尺寸和 RGBA，句柄白名单限制子进程继承。仅从已校验的本地尺寸复制，拒绝无效几何数据。解码进程由 Job 管理，缩略图与快速预览分别使用 512 和 2560 的长边上限。改协议时同步更新版本、两端参数、构建依赖和 [探针](../shell/probe.cpp)。
4. 键盘回调只过滤按键和焦点并投递消息。活动的文件视图由 `IShellWindows` 和 `IFolderView2` 定位，选择、缓存图、较高清图各用一个只保留最新请求的队列。选择跟随通过窗口事件和一次性延时合并，空闲时无需扫描目录。取消后核对请求编号，禁止上一张图覆盖新图。系统缓存用 `SIIGBF_INCACHEONLY`，避免递归触发处理器。
5. 扩展格式需同步检查 `preview::GROUPS`、`decode`、`quick_decode`、`quick.cpp::previewable`、设置和测试。仅预览格式不加入主窗口的 `IMAGE_EXTENSIONS`。保留对网络盘、占位文件、链接、尺寸和读取预算的检查。视频静帧优先由 Media Foundation 的 Source Reader 提取，失败时回退 WinRT。只在点击后加载 MFPlay。

### 置顶预览与只读列表

- `Preview::raise` 统一处理置顶。服务窗口使用 `WS_EX_NOACTIVATE`，不得从文件列表抢走焦点。显示后用一次性定时器校正层级，选择变化和首次内容完成时再确认。前台变化只按 `blur` 关闭或保持置顶。关闭要解除事件和定时器，动图每帧无需更新层级。
- `Pipeline::decodeLoop` 以本地文件属性判断目录，优先于扩展名。例如名为 `素材.mp4` 的文件夹应按目录处理。快速预览专属格式无需修改 `preview::GROUPS`、主窗口图像数组或文件关联。只有高分辨率工作线程读取快照，旧请求通过序号取消，切换时同时清除旧画面、滚动位置、动图和视频状态。
- `quick_read::load` 仅生成显示数据。TXT 有字节和行数上限，目录只取第一层。读取时检查取消标记。文字仅在内容、字号、DPI 或可用宽度变化时重建行索引。排版与绘制共用字宽，避免超长行省略。滚动仅重绘可见行。
- `quick_archive::preview` 通过后缀路由 ZIP、CAB 和系统读取器。需要系统读取器时使用带内存限制的 Windows Job、匿名映射和继承句柄白名单，子进程退出后校验协议版本、计数和字符串边界。原生库只允许从 System32 解析指定格式和过滤器，禁止调用外部解压工具。压缩流、输入、记录数和超时限制详见项目 README。不要从包内条目推导本地操作路径。
- 使用 [quick_tests.cpp](../quick/quick_tests.cpp) 在隔离桌面回归窗口顺序和焦点、三种主题和 DPI 绘制、TXT 编码、快速切换与清理。要验证系统读取器子进程，还需对正式 EXE 运行 `--preview`，检查真实包名和条目。独立归档测试直接调用解析函数，不包含子进程通信。

## 动画、文档和视频验证

- 主窗口在最终静帧到达后启动动画。单个后台线程只保留最新任务，通道收到反馈才继续准备下一帧。关闭会话要解除等待并取消旧任务。暂停、最小化或进入对比时不得持续推进帧。不要一次收集全部帧。
- 快速预览高分辨率线程拥有 Rust 解码流。传路径开启，传空路径指针推进，边长为 0 清除。静帧才进入普通位图缓存。一次性定时器与解码完成消息共同决定切帧，换文件后必须先核对请求编号。返回 RGBA 缓冲区只通过 `quick_free` 释放一次。
- [测试样本](../tests/fixtures) 为自行生成的无声纯色图像和短片。用 `cargo test --locked --offline` 检查帧顺序、暂停、连续切换、JXL、纹理采样、RAW 方向、Office 分页和视频关键帧。原生测试另用项目 README 中的 MSVC 命令。更新原生解码逻辑后，重新检查实际 EXE 的 `--preview` 路径和 COM 探针，区分封面与播放。
- 扩展格式直接依赖的许可文件汇总在 [format-licenses.txt](../assets/format-licenses.txt)，随应用编译。更改依赖时核对版本及许可。

## 容易引入回归的地方

- **画布边界**　区分格子外框 `frame`、可绘制区域 `canvas` 和图片矩形。指针按下时确定拖动目标，移动到其他格仍保持原目标。分割线优先接收自己的拖动。缩放后仍要按画布裁剪。
- **像素准确性**　适应模式按相对比例缩放，100% 模式按物理像素显示。检查旋转、镜像及不同 DPI 下的坐标反算。取色读取原始 RGBA，显示用的通道转换、透明棋盘格和差异着色不能污染取样。
- **差异缓存**　A/B 内容、通道、配对或增益变化时检查 `clear_difference`。差异图以 A 为基准，B 按画幅重采样。不同分辨率可能带来边缘差异。概览和原图块需要分别验证。
- **新增格式**　先验证整图解码、异常输入和样图，再扩展 `IMAGE_EXTENSIONS`。需要支持大图时补齐概览、区域读取和取消路径。在隔离环境重新注册并验证新扩展名。
- **系统设置**　主窗口与预览服务各有独立的 Run 值。文件关联的 `--unregister` 仅清理本工具的 ProgID、OpenWithProgids、RegisteredApplications 及 Capabilities，必须保留 `ThumbnailBackup`。停用缩略图要走 `shell::apply(&[])`。注册表测试只能在测试子键中执行。
- **主题与设置**　为每种主题更新 `Palette` 和 `configure_style`，检查标题栏、工具栏、所有菜单、设置和关于窗口、状态栏、悬停与禁用状态，以及透明棋盘格。系统跟随在当前 3 秒 repaint 周期内检测变化。设置 JSON 的版本由 `SCHEMA_VERSION` 管理；读取或迁移失败时保留损坏文件并提示。

## 性能排查入口

| 现象 | 优先检查 |
| --- | --- |
| 快速翻图后闪回旧图 | `Slot.request`、`Slot.revision`、`Queue::cancel` 和 `poll` 中的编号匹配 |
| 预读没有命中 | 目录扫描是否完成、方向和去重、文件是否被改写、`budget_for` 是否允许缓存。预读和前台共用两个工作线程 |
| 放大后仍模糊 | `Slot.source` 是否存在、`Tiles::paint` 的显示比例和可见块数、`Tiles::error`。每块边长 512，最多 6 个待完成的图块请求 |
| 某种大图耗时或超限 | 检查是否走到 `decode_image` 的整图路径。`MAX_DECODE_BYTES` 为 512 MiB，属于解码限制。进程总内存还包含已显示图片、图块、临时缓冲及系统编解码器开销 |

## 修改后如何验证

在项目根目录运行 `cargo test --locked --offline <筛选词>`。一次选一个筛选词，确认输出中有测试实际执行。发布前再按 [完整流程](../README.md#编译与测试) 运行全量检查。

| 变更 | 可用筛选词 | 重点检查 |
| --- | --- | --- |
| 网格、拖动、菜单 | `ui::canvas::tests` | 2–9 格无重叠、拖动目标、分割线、放大后的绘制量 |
| 主题、设置与应用身份 | `ui::theme_tests`、`settings::tests`、`instance::tests` | 两套主题 token、JSON 往返与损坏备份、单实例 Mutex 的建立和释放 |
| 视口和同步 | `viewport::tests`、`rejoining_sync` | 缩放锚点、旋转后翻转、恢复同步和选中格 |
| 缩略图栏 | `thumbnail`、`navigating_to_running_preload` | 300 张目录、快速切换、可见范围、缓存和请求上限、收起与重启、滚轮和方向键、对比隐藏、长文件名与 DPI |
| 加载与预读 | `loader::tests`、`prefetch`、`progressive_preview` | 取消、预算、前后各两张、预览先于原图 |
| 大图与取色 | `large::tests`、`wic::tests`、`tiled_diff`、`gigapixel` | 跨条带读取、原图块取色、差异像素 |
| Windows 预览 | `ui::integration::tests`、`shell::tests`、`embedded::tests`、`preview::tests` | 三主题、DPI、处理器跳过与恢复、独立 COM 探针、文件限额、合成场景、PDF 翻页和曝光。原生交互测试另见 [quick_tests.cpp](../quick/quick_tests.cpp) |
| 系统集成 | `platform::startup::tests`、`embedded_application_icon` | 隔离键启停与路径迁移、窗口 PNG。发布 EXE 的 ICO 还要单独检查 |

[tests.rs](tests.rs) 使用真实后台任务和无窗口 egui 上下文，其他单元测试分布在各模块内。`gigapixel` 用例创建逻辑大小约 3 GiB 的稀疏 BMP，文件系统不支持稀疏文件时会提前返回。该用例无法替代真实大文件的耗时和内存实测。开机启动注册表测试使用专属随机子键；不要将其改到实际 Windows `Run` 键。

每次迭代同步更新受影响的菜单说明、限制和测试。发布时在项目 README 记录版本、产物校验值、已验证场景和未验证项。
