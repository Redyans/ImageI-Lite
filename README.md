# Image I Lite

面向 Windows 10/11 x64 的中文离线看图工具，支持文件夹翻图、最多 9 张图片对比、大图分块预览和像素取色。旋转、翻转和通道切换只改变预览，不会写回原图。

GitHub 仓库：[Redyans/ImageI-Lite](https://github.com/Redyans/ImageI-Lite)。版本说明和发布附件以 GitHub Releases 为准，仓库保持私有。

**直接使用**　从 [GitHub Releases](https://github.com/Redyans/ImageI-Lite/releases/latest) 下载 `ImageI-Lite.exe` 并双击。只复制这个 EXE 即可使用，依赖 Windows 系统字体和支持 OpenGL 的显卡驱动。免安装，无广告、遥测或后台更新，无需其他 WinTool 工具、Rust、WebView2 或另装 VC 运行库。

**接手开发**　在 `G:\WinTool\ImageI-Lite` 迭代。本机维护先读 `G:\WinTool\AGENTS.md`，再看 [源码维护指南](src/README.md)。后者按功能列出修改位置、数据流和回归测试。[建议.md](建议.md) 保留设计备选，已实现的功能以本页和源码为准。

[常用操作](#常用操作) · [多图检查](#多图检查) · [加载与内存](#加载与内存) · [命令行与系统设置](#命令行与系统设置) · [编译与测试](#编译与测试) · [发布与回退](#发布与回退)

## 常用操作

| 位置 | 功能 |
| --- | --- |
| 文件 | 打开图片 Ctrl+O、打开文件夹 Ctrl+Shift+O |
| 编辑 | 复制路径、左右旋转、水平或垂直翻转、重置 |
| 视图 | 单图时用方向键 ← / → 翻图，0 适应窗口，F 按实际像素显示，I 切换像素取色 |
| 对比 | Ctrl+K 选择多图、新建 2–9 个空画布、添加图片、关闭选中图片、布局和同步开关 |
| 设置 | 开机启动开关、注册当前用户的看图应用、打开 Windows 默认应用设置 |
| 帮助 | 查看鼠标操作和快捷键、打开“关于”信息 |
| 快捷工具栏 | 1–6 依次切换 RGBA、RGB、R、G、B、A。进入对比后，取色右侧显示并排对比、A/B 切换、滑动分割线 |

- 工具栏宽度小于 738 逻辑像素时会收起取色和对比按钮，仍可用「视图」「对比」菜单或快捷键。
- 在图片内按住左键或中键平移，滚轮以指针为中心缩放，最大 6400%。在图片外的背景、标题栏空白处或状态栏按住左键拖动窗口。拖动以按下位置判定。透明像素所属的图片矩形也算图片区域。
- 单图翻页只扫描当前目录这一层，按文件名排序，忽略 ASCII 大小写，首尾循环。文件名中的数字按文本排序。
- 当前支持 PNG、JPEG、WebP、GIF、BMP、ICO、TIFF、TGA、HDR、DDS、PSD。动图只看静态帧，DDS 预览首面首层，PSD 读取合成图，部分压缩格式和位深不支持。图像转换为 8 位 RGBA 预览。

## 多图检查

1. 一次拖入 2–9 张图片，或用「对比 → 新建空画布」重建指定数量的画布。自动网格按行填充，2 张横排，3–4 张为 2 行 2 列，5–6 张为 2 行 3 列，7–9 张为 3 行 3 列。「画布排列」还能选单行、单列或指定 2–4 列。
2. 已在网格中时，拖入的第一张会替换落点所在格，未命中画布时替换选中格。其余图片循环填空，再追加到 9 格为止。**要保留已有图片，用「对比 → 添加图片…」**。`Del` 清空选中格，保留磁盘文件。
3. 默认同步位置、缩放、旋转、翻转和通道。取消「对比 → 同步视口与通道」可在网格中单独调整。重新开启时按选中格对齐。单画面对比始终共用一个视口，关闭同步后在该模式切换通道仍同时作用于 A、B。
4. 默认比较前两张有效图片。要比较指定版本，在网格中选中图片，再用「对比 → 选择 A / B 画布」指定或交换两侧。

| 快捷键 | 操作 |
| --- | --- |
| B | 原位查看。按住空格临时切换，松开恢复。左右方向键固定查看 A 或 B |
| W | 左侧 A、右侧 B，拖动中线调节显示范围，用「分割线居中」复位 |
| D | 高亮差异，增益 1–16 倍。暗色表示相同，红橙至黄色表示变化 |
| G | 回到原来网格，保留独立视图 |
| I | 开关像素取色。悬停查看从零开始的源图坐标、RGBA，单击复制 #RRGGBBAA |
| Esc | 每次退出一层，优先返回网格，再关闭取色，最后退出多图并优先打开选中图 |

再次按当前模式键 `B`、`W` 或 `D` 也可回到网格。在单画面内拖入一张图，A/B 模式替换正在显示的一侧，分割线模式按落点替换左图或右图，差异模式替换 A。

单画面对比以 A 的画幅和初始视口为准。B 的宽高分别映射到 A，两图比例不同时会拉伸。差异使用对应像素的最大通道绝对差，RGBA 包含 Alpha，其他通道只检查所选分量。取色读取解码后的 8 位 RGBA，不读取棋盘格、插值色或高亮色。差异模式取原图 A。分块图片的概览使用缩略图比较，检查细小差异请放大到 100% 并等待高清块补齐。

## 加载与内存

- 单图扫描完成后先预读翻图方向的两张，再预读反方向的两张。小目录自动去重。两个工作线程优先处理前台任务，最多同时执行一个预读任务。超出缓存预算时可跳过预读。快速翻图会取消无关任务并丢弃过期结果，部分解码调用需返回后才能响应取消。
- 原图及概览缓存按 Windows 可用物理内存的 10% 调整，范围 16–768 MiB，最多 32 项。高清图块另有按内存调整的 16–192 个 512×512 缓存名额。正在显示的图片、解码临时数据、系统编解码器和显存另计。
- 未命中缓存时，支持渐进预览的图片达到 400 万像素后可先显示长边最多 1024 像素的预览，再补齐原图。达到 1600 万像素或超出显卡纹理边长时，支持分块的格式优先使用长边最多 1536 像素的概览，放大后按视口读取高清块。可见块数超出预算时继续显示概览，取色可单独请求原图块。
- 可直接定位的格式包括未压缩 24/32 位 BMP、常见灰度及 RGB(A) 的 8/16 位 TIFF 与 BigTIFF、未压缩真彩 TGA、支持的 DDS 首层、RGB PSD 的原始或 RLE 合成图。压缩 TIFF 以条带或瓦片为单位，单块解压上限 128 MiB。PNG、JPEG 等由系统 WIC 请求矩形，部分格式仍需要顺序解码前面的扫描行。其他不支持局部读取的格式走受限整图解码，受显卡边长和 67,108,864 像素上限约束。

## 命令行与系统设置

在项目根目录运行下面任意一条 PowerShell 命令即可试用。单个文件、单个目录和多张图片与拖放共用同一套处理逻辑。每次启动会创建新窗口，当前版本没有将请求转发到已有实例。

```powershell
.\dist\ImageI-Lite.exe ".\assets\previews\compare.png"
.\dist\ImageI-Lite.exe ".\assets\previews"
.\dist\ImageI-Lite.exe ".\assets\previews\side-a.png" ".\assets\previews\side-b.png"
```

| 项目 | 当前行为与维护位置 |
| --- | --- |
| 设置窗口 | 「通用设置、界面与主题、启动与常驻、图片预览」四类设置。主题可选跟随系统、深色、日间，即时生效 |
| 主题配置 | UTF-8 JSON，模式字段带 `schema_version`。优先写 EXE 同目录的 `ImageI-Lite.settings.json`，目录不可写时回退至 `%LOCALAPPDATA%\ImageILite\settings.json`。损坏文件会重命名备份并提示。复制 EXE 时可不带设置文件 |
| 日志和缓存 | 当前不写诊断日志。图片、预读队列和图块保存在进程内存中，退出释放 |
| 开机启动 | 「设置 → 开机启动」默认关闭。启用后在 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 写入名为 `ImageILite` 的值，内容为 `"EXE 完整路径" --autostart`。登录后打开普通窗口。移动 EXE 后可在「设置」中修复路径或关闭 |
| 默认看图程序 | 「设置 → 设为默认看图应用…」或 `--register` 将应用注册到当前用户并打开 Windows 设置。具体格式由用户在系统中确认。移动 EXE 后需重新注册 |
| 撤销文件关联注册 | `--unregister` 清理本工具的关联注册，开机启动需在菜单单独关闭。两个注册命令都会修改当前用户设置，不用于日常启动测试 |
| 应用身份与单实例 | Windows AppUserModelID 为 `Redyans.ImageILite`。同一 Windows 会话只允许一个主进程。第二次启动会提示，暂不向已运行窗口转发待打开图片 |

文件关联使用 `HKCU\Software\Classes\ImageILite.File`、各扩展名的 `OpenWithProgids`、`HKCU\Software\ImageILite\Capabilities` 和 `HKCU\Software\RegisteredApplications` 中的 `Image I Lite` 值。多个便携副本共用这些标识，建议从固定位置的发布版注册。

## 编译与测试

使用 Rust stable 的 `x86_64-pc-windows-msvc` 工具链、rustfmt、Visual Studio C++ Build Tools 和 Windows SDK。发布脚本从 `%USERPROFILE%\.cargo\bin\cargo.exe` 调用 Cargo，按默认的 `target\release` 路径取产物。构建机首次缺少依赖时，可在允许联网的环境执行 `cargo fetch --locked --target x86_64-pc-windows-msvc` 准备缓存。

直接依赖由 [Cargo.toml](Cargo.toml) 声明，准确版本以 [Cargo.lock](Cargo.lock) 为准。当前锁定的版本如下。

| 用途 | 直接依赖 |
| --- | --- |
| 窗口与绘制 | eframe 0.33.3（Glow）、egui 0.33.3 |
| 图像解码 | image 0.25.10、image_dds 0.7.2、psd 0.3.5、tiff 0.11.3 |
| 文件选择与 Windows 接口 | rfd 0.15.4、winreg 0.55.0、windows-sys 0.61.2 |
| 主题配置 | serde 1.0.230、serde_json 1.0.157 |

在 PowerShell 中逐步执行，任一步失败先处理报错。以下检查不会更新 `dist`。测试会在临时目录创建样图，开机启动测试使用隔离的注册表子键，不写实际启动项。

```powershell
Set-Location -LiteralPath 'G:\WinTool\ImageI-Lite'
cargo fmt --check
cargo check --locked --offline
cargo test --locked --offline
```

找不到 `rc.exe` 时，检查 Windows SDK 或将环境变量 `RC` 设为资源编译器完整路径。修改图标时先运行 [生成脚本](assets/generate-icon.ps1) 更新 ICO 和 PNG。[build.rs](build.rs) 嵌入 EXE 图标和版本信息，`application_icon` 嵌入窗口 PNG，标题栏标记由 `ui.rs` 的 `brand` 单独绘制。

## 发布与回退

1. 检查 [源码维护指南](src/README.md) 中与改动相关的测试。发布新版本时同步 `Cargo.toml` 的数字版本号、锁文件和文档，检查依赖变动。保留上个可用 EXE 和匹配的源码、锁文件，备份放在 `dist` 外。
2. 检查通过且目标 EXE 未被占用时执行下列发布命令。[发布脚本](build-release.ps1) 启用静态 MSVC CRT，编译成功后将 `target\release\imagei_lite.exe` 复制为 `dist\ImageI-Lite.exe`。若旧版正在运行，保留用户窗口，改在独立的临时源码副本中构建，注明新产物路径。

```powershell
.\build-release.ps1 -Offline
$exe = Get-Item -LiteralPath '.\dist\ImageI-Lite.exe'
$exe.VersionInfo.FileVersion
$exe.Length
(Get-FileHash -LiteralPath $exe.FullName -Algorithm SHA256).Hash
(Get-AuthenticodeSignature -FilePath $exe.FullName).Status
```

3. 从 `dist` 启动，再将 EXE 单独复制到含中文和空格的新目录，离线验证打开、拖放、快速翻图、对比和加载中退出。检查重复启动、只读目录、最小窗口及 100%、125%、150% 缩放。文件关联和登录启动仅在隔离环境验证。
4. 记录测试环境、样图尺寸与格式、冷启动耗时、空闲 CPU 和内存、大图首屏及峰值内存，注明未验证项。若需回退，在程序退出后用备份恢复同路径 EXE，源码与锁文件也应回到匹配版本。若路径改变，重新核对文件关联和启动项。

### 现有发布记录

| 版本 | 发布文件 | 字节数 | 验证 | 签名 |
| --- | --- | ---: | --- | --- |
| 0.2.0 | GitHub Release 附件 `ImageI-Lite.exe` | 7,931,904 | 39 项测试通过，Cargo.lock 已锁定 | 未签名 |
| 0.1.0 | 旧版历史记录 | 7,694,848 | Cargo.lock 已锁定 | 未签名 |

### 0.2.0

- 新增跟随系统、深色、日间三种主题，主题选择可持久化并随 Windows 应用颜色模式变化。
- 新增统一设置窗口和关于信息，补齐工具版本号。
- 新增 Windows AppUserModelID 和单实例保护，窗口关闭控件补充中文提示。
- 开机启动、主题设置和注册表测试使用隔离状态验证，用户实际开机登录和 Windows 默认应用操作尚未验证。
- 第二次启动当前只提示已有窗口，不会转发命令行图片。运行日志功能尚未实现。
- 升级会写入新的 `ImageI-Lite.settings.json` 主题配置。首次选择主题后生成，旧版没有该配置文件。
- 构建日期：2026-12-27。EXE 文件版本和产品版本均为 `0.2.0`，Windows 图标和版本资源已嵌入。
- SHA-256：`BA60F7E52A86193E0F3E51ED04CE504E96EA351D92A04A36A77A3FE0907D1C72`。
- 本地 `dist\ImageI-Lite.exe` 当时仍被一个正在运行的 0.1.0 窗口占用，因此保留旧文件。0.2.0 从独立暂存目录上传为 Release 附件，窗口退出后可再更新本地 `dist`。

### 0.1.0

内嵌应用图标与窗口图标，新增默认关闭的当前用户开机启动开关。

SHA-256　旧版 `0.1.0`：`C790AFAE34A799ABF7A0D45B089B0F11EA3F45DD3E21989571553D1A1B885451`

关于窗口显示的版本号、EXE 文件版本与本节发布版本保持一致。实际 Windows 登录启动、默认应用双击、跨机便携、各档 DPI、离线断网和性能数据应分别验证并记录。

### 界面示例

[对比菜单](assets/previews/menu-compare.png) · [分割线与取色](assets/previews/wipe.png) · [差异高亮](assets/previews/difference.png) · [3 GiB 整图](assets/previews/large-fit.png) · [100% 局部](assets/previews/large-detail.png)
