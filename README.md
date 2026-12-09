# Make 5771 Great Again · MAA (`v0.10.0`)

面向《忘却前夜》（*Morimens*）的轻量级 **egui + MaaFramework v6** 桌面端运行壳层、可视化流程编辑器与取图工具。

> **版本说明**：`v0.8.0` 起底层切换为 MaaFramework v6 与标准 ProjectInterface V2 格式。如需旧版自研识别引擎与 `.m5771pack` 流程/示例包，请切换到分支 `legacy-v0.7` 或标签 `v0.7.8`。

在保留原版「守密人行动终端」视觉风格（4 套浅/深色主题皮肤、12 张侧边角色立绘、17 枚 Q 版动态情绪表情包、毛玻璃卡片与无边框 8 向缩放窗口）的同时，将截图、图像识别、OCR、后台输入与状态机执行完全交由成熟的 **[MaaFramework v6](https://github.com/MaaXYZ/MaaFramework)** 负责。

## 核心特性

- **标准 ProjectInterface V2 兼容**：直接读取项目根目录的 `interface.json` 与 `resource/` 资源包，支持 `controller` / `resource` / `group` / `global_option` / `task` 以及 `select`、`switch`、`checkbox`、`input`（含正则校验与密码掩码）和嵌套子选项。
- **动态加载 MaaFramework（LGPL-3.0 友好）**：通过 `maa-framework` 2.0 的 `dynamic` 模式按需加载 `runtime/MaaFramework.dll`（Linux 为 `libMaaFramework.so`）。缺失时优雅提示下载与放置路径，不会直接闪退，也方便随时替换新版 MAA 动态库。
- **保留原版视觉灵魂**：
  - 4 套内置皮肤：`弥萨格金`、`深海青`、`杏白暖`、`暗夜红`（均支持跟随系统或手动切换深浅色；支持无边框毛玻璃标题栏与系统原生标题栏切换，并自动记忆窗口尺寸）
  - 12 张内置角色立绘卡面（独立侧边栏排版，默认 `1180×760` 开箱可见，不遮挡卡片文字）
  - 17 枚内置 Q 版表情包（随待命 / 连接中 / 运行中 / 成功 / 失败 / 急停 / 缺引擎状态自动切换情绪）
  - 内嵌精简版 `NotoSansCJKsc-UI.otf`（OFL 许可），避免无中文字体环境出现豆腐块
- **内置取图与调参工具（「取图」页）**：
  - 自动扫描 `pipeline/**/*.json` 中的 `TemplateMatch` 模板引用，标出待截取 / 已就绪状态
  - 支持实时截屏、后台非阻塞系统文件选择框（Windows `comdlg32` `GetOpenFileNameW` / Linux `zenity`·`kdialog`）、本地路径载入或直接拖拽 PNG/JPG 到窗口
  - 支持 `0.25x–6x` 画布缩放（`Ctrl+滚轮` / 工具栏）与平移（空格 / 中键拖拽）、框选与像素微调、按 `display_short_side`（默认 `720p`）等比缩放保存 PNG
  - **绿幕涂抹（`green_mask`）**：内置像素画笔/橡皮擦、半径调节、撤销/重做、反选/清空/重置，保存为 `(0, 255, 0)` 纯绿忽略区并自动开启 `green_mask: true`
  - **ColorMatch 交互取色**：支持 RGB(4) / HSV(40) / GRAY(6) 单点或框选采样、`lower`/`upper`/容差微调、实时洋红命中高亮预览、推荐 `count` 与一键写回流程
  - **页内单步识别自测**：未保存 PNG 前即可通过 `Resource::override_image` 离线测试当前模板或取色参数，并在画布上直接叠加命中框与候选框
  - 保存后自动热重载 MaaFramework 资源，并可一键复制标准 MaaFramework v6 `TemplateMatch` / `ColorMatch` JSON 片段（含可选外扩 ROI）
- **内置可视化流程编辑器（「流程」页）**：
  - 直接无损读写标准 `interface.json` 与 `resource/base/pipeline/*.json`，自动保留高阶字段（`option` / `focus` / `attach` / `Custom` 等）
  - 内置 3 套「新建流程」向导预设（空白 1 步 / 顺序点击 3 步 / 循环刷关骨架 5 步）与 5 种快捷步骤添加（找图点击 / 识字点击 / 等待分支 / 键盘按键 / 停止任务）
  - 支持 **50 步撤销 / 重做**（`Ctrl+Z` / `Ctrl+Shift+Z` / `Ctrl+Y`）、**步骤拖拽排序**与上/下移、复制、删除、全局安全重命名（同步更新所有 `next` / `on_error` / `target` / `interface.json` 引用）、单任务一键试跑、`Ctrl+S` 原子保存热重载，以及单节点原始 JSON 折叠编辑器
  - **只读迷你流程图（`flow_graph.rs`）**：分层 DAG 拓扑预览，区分 `next` 实线 / `on_error` 虚线 / `jump_back` 与循环回弧、孤立节点开关、缩放/适应，点击节点直接定位并展开对应步骤
  - **`interface.json` 选项编辑器**：可视化增删改 `Select` / `Switch` / `Checkbox` / `Input` 选项，并绑定到任务或全局参数
  - **单步实时调试**：展开任意步骤即可对当前截图（或即时截屏）执行识别自测与试执行动作，查看得分、候选框、推荐阈值（一键应用）、OCR 文本、`ColorMatch` 像素数与调试标注缩略图
  - **MaaFramework v6 表单覆盖**：支持 `TemplateMatch.green_mask`、`OCR`（`engine` / `condition` / `only_rec` / `model` / `color_filter` / `replace`）、`And` / `Or` 复合识别、`StartApp` / `StopApp` / `Scroll` / `MultiSwipe` / `BindTarget`、`Click.target_method` 与节点级控制字段
  - **与「取图」页双向联动**：在任意找图或找色步骤跳转「取图」后，可一键 **保存并写回流程** / **写回流程 (ColorMatch)** 自动回填参数
  - 同时附带官方 `schemas/interface.schema.json` 与 `schemas/pipeline.schema.json` 及 `.vscode/settings.json`，随时无缝切换 **VS Code** 或 **MaaPipelineEditor** 协同编辑
- **快速冷启动优化**：首帧仅加载内嵌精简 CJK 字体（~442 KB）与当前可见立绘/表情；12 张立绘与 17 枚表情按需懒解码，系统大体积回退字体（如 Windows `msyh.ttc` ~20 MB）、目录扫描与 MaaFramework 动态库加载均延后到首帧显示后的后台线程执行，并在日志中输出 DLL 加载耗时。
- **推理加速与安全诊断**：「设置」页支持切换推理加速后端（`Auto` / `CPU` / `DirectML` / `WebGPU` + GPU 设备编号）；启动与刷新时自动递归扫描 Pipeline 中的 PPOCR 节点并核验 `det.onnx` / `rec.onnx` / `keys.txt`（「运行」页顶部预警并支持一键打开模型目录）；提供 `F9` 全局急停（即时调用 `MaaTaskerPostStop` 并切换安全停止状态）、`F5` 快捷扫描窗口、`SaveOnError` / `SaveDraw` 实时开关、结构化资源加载错误诊断、「日志」页内置 `debug/on_error` 与 `debug/vision` 调试截图浏览（一键送入「取图」修正模板），以及崩溃自动记录到 `crash.log`。

## 目录结构

```text
maa-5771/
├── interface.json                  # ProjectInterface V2 资源包入口清单
├── resource/
│   ├── README.md                   # 资源目录结构、720p 缩放规范与覆盖层说明
│   └── base/
│       ├── pipeline/starter.json   # 起步自检 + 活动刷关 / 日常领取骨架
│       └── image/                  # 模板 PNG 存放目录（通过「取图」页截取）
├── CREDITS.md                      # 立绘 / 表情 / 字体 / 开源依赖鸣谢与版权说明
├── schemas/                        # MaaFramework v6 官方 JSON Schema
├── runtime/                        # 放置官方 MaaFramework v6 bin/ 动态库（不提交 git）
├── config/config.json              # 自动持久化的用户配置（不提交 git）
├── debug/                          # MaaFramework 日志与识别截图（不提交 git）
├── assets/                         # 图标、17 枚 Q 版表情、12 张立绘、精简 CJK 字体
└── src/
    ├── main.rs                     # 入口与崩溃日志钩子
    ├── app.rs                      # 5 页 egui 界面（运行 / 流程 / 取图 / 日志 / 设置）
    ├── flow.rs                     # 无损 ProjectInterface V2 / Pipeline v6 工作区模型
    ├── flow_ui.rs                  # 「流程」页可视化编辑器 UI（含撤销重做、拖拽排序与选项编辑）
    ├── flow_graph.rs               # 只读分层 DAG 迷你流程图渲染与定位
    ├── engine.rs                   # 独立工作线程、MaaFramework v6 动态封装与单步测试
    ├── interface.rs                # ProjectInterface V2 解析、自检与 Override 合并
    ├── config.rs                   # 原子写入的用户配置、推理后端偏好与清单对账
    ├── cropper.rs                  # 截图裁剪、绿幕涂抹、ColorMatch 取色、OCR 检查与文件选择器
    ├── paths.rs                    # 基于可执行文件目录的路径解析（不依赖 CWD）
    ├── theme.rs                    # 4 套主题配色与控件样式
    ├── art.rs                      # 侧边立绘栏与网格羽化渲染
    └── mascot.rs                   # 17 枚内嵌 Q 版表情纹理加载
```

## 快速开始

### 1. 准备 MaaFramework v6 动态库

从 [MaaFramework Releases](https://github.com/MaaXYZ/MaaFramework/releases/tag/v6.0.0) 下载对应平台的 `v6.0.0` 压缩包（Windows 为 `MAA-win-x86_64-v6.0.0.zip`，Linux 为 `MAA-linux-x86_64-v6.0.0.zip`）：

- **编译期**（`bindgen` 生成 FFI 绑定）：解压后设置环境变量 `MAA_SDK_PATH=/path/to/maa-sdk`
- **运行期**：将 `maa-sdk/bin/` 下的全部动态库复制到 `maa-5771/runtime/`（或保持 `MAA_SDK_PATH` 环境变量，或在「设置」页指定自定义路径）

### 2. 编译与运行

```bash
# Windows (PowerShell)
$env:MAA_SDK_PATH = "D:\sdk\MAA-win-x86_64-v6.0.0"
cargo run --release

# Linux
export MAA_SDK_PATH=/path/to/MAA-linux-x86_64-v6.0.0
cargo test
cargo run --release
```

> Linux 下编译需要 `libclang-dev` 及 `egui`/`eframe` 窗口依赖（见 `.github/workflows/ci.yml`）。

### 3. 截取模板并运行

1. 启动《忘却前夜》桌面端，在「运行」页点击 **扫描窗口** → **连接窗口**。
2. 先勾选 **连接与截图自检** 点击 **开始执行**，确认引擎、资源包与连接正常。
3. 切到「流程」页（或在「运行」页点击 **+ 新建流程** / 任务右侧 **编辑**），可直接新建、编排、试跑和保存流程；在任意找图步骤中点击取图，框选后点击 **保存并写回流程** 即可完成模板与 ROI 绑定。
4. 也可以直接切到「取图」页批量补齐缺失模板，或用 VS Code / MaaPipelineEditor 打开 `resource/base/pipeline/*.json` 编辑高阶节点图（自带 Schema 校验）。

## 开源许可与致谢

- 本项目 Rust 壳层代码基于 **MIT License** 开源（见 [LICENSE](./LICENSE)）。
- 底层自动化引擎 **[MaaFramework](https://github.com/MaaXYZ/MaaFramework)** 与 **[maa-framework-rs](https://github.com/MaaXYZ/maa-framework-rs)** 基于 **LGPL-3.0** 许可发布；本项目以动态加载方式调用，请遵守 LGPL-3.0 保留动态库可替换性与对应许可证文件。
- 内嵌字体子集源自 Google **Noto Sans CJK SC**（SIL Open Font License 1.1）。
- `assets/emoji/` 与 `assets/art/portraits/` 中的《忘却前夜》（*Morimens*）Q 版表情与角色立绘仅限个人同人非商用使用；完整素材来源与归属见 [CREDITS.md](./CREDITS.md)，如对外商用或再分发请自行替换或移除。
