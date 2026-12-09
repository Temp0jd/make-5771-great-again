# 鸣谢与素材来源（CREDITS）

本项目为**非官方同人工具**，与《忘却前夜》（Morimens）的开发商、发行商及运营商无任何关联。
下列游戏相关美术素材的著作权归原权利人（B.I.A.V. Studio / Qookka Games 等）所有，仅用于**非商业的个人学习与交流**；
权利人如有异议，请通过项目 Issues 联系，我们会立即移除相关文件。

美术素材**不适用**本项目的 MIT 代码许可证，其再使用须遵循原权利人的规定。

## 1. 内嵌背景立绘（`assets/art/portraits/`）

用于界面侧边栏的半透明角色立绘装饰（12 张，最长边 ≤512px）。

| 文件 | 原始文件 | 来源 |
| --- | --- | --- |
| `agrippa-portrait-card.png` | Agrippa_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/e/ec/Agrippa_Portrait_Card.png/revision/latest?cb=20260722003926) |
| `aigis-portrait-card.png` | Aigis_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/8/83/Aigis_Portrait_Card.png/revision/latest?cb=20260722003559) |
| `alva-portrait-card.png` | Alva_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/e/eb/Alva_Portrait_Card.png/revision/latest?cb=20260722002245) |
| `aurita-portrait-card.png` | Aurita_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/8/8f/Aurita_Portrait_Card.png/revision/latest?cb=20260722011831) |
| `casiah-portrait-card.png` | Casiah_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/0/08/Casiah_Portrait_Card.png/revision/latest?cb=20260721234910) |
| `castor-portrait-card.png` | Castor_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/c/c8/Castor_Portrait_Card.png/revision/latest?cb=20260721234958) |
| `celeste-portrait-card.png` | Celeste_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/c/c7/Celeste_Portrait_Card.png/revision/latest?cb=20260722012053) |
| `clementine-portrait-card.png` | Clementine_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/9/9e/Clementine_Portrait_Card.png/revision/latest?cb=20260721235606) |
| `daffodil-portrait-card.png` | Daffodil_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/9/97/Daffodil_Portrait_Card.png/revision/latest?cb=20260721235309) |
| `ogier-portrait-card.png` | Ogier_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/1/1e/Ogier_Portrait_Card.png/revision/latest?cb=20260722001309) |
| `ramona-timeworn-portrait-card.png` | Ramona-Timeworn_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/c/cb/Ramona-Timeworn_Portrait_Card.png/revision/latest?cb=20260722000957) |
| `wanda-portrait-card.png` | Wanda_Portrait_Card.png (406x614) | [Morimens Fandom Wiki](https://static.wikia.nocookie.net/forget-last-night-morimens/images/2/2c/Wanda_Portrait_Card.png/revision/latest?cb=20260721234440) |

## 2. 内嵌表情包与图标（`assets/emoji/`、`assets/icon.*`）

界面中用于运行状态情绪反馈与装饰的 17 张 Q 版表情包以及应用图标，源自 Morimens 社区公开表情素材，沿用原项目非商业同人使用范围。

## 3. 字体（`assets/fonts/`）

- **Noto Sans CJK SC**（`NotoSansCJKsc-UI.otf`，Google / Adobe），依据 [SIL Open Font License 1.1](https://scripts.sil.org/OFL) 许可裁剪为仅包含界面所需字形的轻量 UI 子集。
- **Maa5771 Fallback Box**（`fallback-box.ttf`，736 字节）：本项目自建的最小单字形 `U+25FB` 空心方框回退字体（MIT），用于修正 `epaint 0.35` 关闭默认字体时的字形存在性检测。

## 4. 核心开源依赖

- **[MaaFramework](https://github.com/MaaXYZ/MaaFramework)** & **[maa-framework-rs](https://github.com/MaaXYZ/maa-framework-rs)**：LGPL-3.0 协议。本项目通过动态加载（`runtime/MaaFramework.dll` / `libMaaFramework.so`）调用，用户可随时自由替换官方或自行编译的同版本动态库；发行包中同步附带 `runtime/MAA-LICENSE.md`。
- **[egui / eframe](https://github.com/emilk/egui)**：MIT / Apache-2.0 双许可，提供轻量桌面 GUI 壳。
