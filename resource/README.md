# 资源目录说明（`resource/`）

本目录遵循 **MaaFramework v6 标准 Resource Bundle 结构**，与项目根目录的 [`interface.json`](../interface.json)（ProjectInterface V2）配合使用。

## 目录结构

```text
resource/
└── base/
    ├── pipeline/
    │   └── starter.json      # 节点流水线定义（TemplateMatch / OCR / Click / WaitFreezes 等）
    ├── image/                # 模板截图 PNG（相对路径对应 pipeline 中的 template 字段）
    │   ├── event/
    │   │   ├── start.png
    │   │   ├── auto_off.png
    │   │   ├── settlement.png
    │   │   ├── again.png
    │   │   └── no_stamina.png
    │   └── daily/
    │       ├── mission_entry.png
    │       ├── claim_all.png
    │       └── confirm.png
    └── model/                # （可选）放 PaddleOCR 模型文件后即可使用 OCR 节点
        └── ocr/
```

> 仓库默认不包含游戏内截图，只提供 `pipeline/starter.json` 骨架。请在游戏画面中截取所需按钮并保存到 `resource/base/image/` 对应路径。

## 坐标与缩放规范

- `interface.json` 中默认控制器设置了 `"display_short_side": 720`，即无论游戏窗口为 1080p、1440p 还是 4K，MaaFramework 都会在识别前将短边等比缩放到 **720 px**（16:9 下为 `1280×720`）。
- 使用 **Maa5771 内置「取图」页** 框选模板时，请保持「按控制器短边（720p）自动缩放」开启，工具会自动将裁剪出的 PNG 与生成的 `roi` 换算到 720p 坐标系，并在保存成功后自动热重载资源。

## 快速补齐模板步骤

1. 在「执行」页扫描并连接《忘却前夜》窗口。
2. 点击「截屏并取图」，或将本地截图直接拖入 Maa5771 窗口。
3. 在「取图」页顶部「缺失模板清单」中点击某一项（例如 `event/start.png`），自动填充保存路径与节点名。
4. 在截图画布上拖动框选按钮区域，点击 **保存为 PNG 模板**。
5. 如需新增节点或微调 `roi` / `threshold`，点击 **复制 JSON 片段**，用 VS Code（本仓库已配好 `.vscode/settings.json` Schema 自动补全与校验）或 **MaaPipelineEditor** 编辑 `resource/base/pipeline/*.json`。

## 排查识别失败

- 在「设置 → 诊断」中开启 **出错时保存截图**（默认已开启）或 **保存识别绘制图**。
- 任务失败后切到「日志」页，在「调试截图」卡片中即可看到 `debug/on_error/` 与 `debug/vision/` 最新截图，点击 **送去取图** 可一键重新框选修正模板。

## 扩展多套资源或覆盖层（Overlay）

可在 `resource/` 下新建叠加目录（如 `resource/en_us/` 或 `resource/event_2026/`），并在 `interface.json` 的 `resource[].path` 数组末尾追加：

```json
"path": [
  "{PROJECT_DIR}/resource/base",
  "{PROJECT_DIR}/resource/event_2026"
]
```

后加载的目录会自动覆盖同名节点和图片，无需复制整套 `base`。
