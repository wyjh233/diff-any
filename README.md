<div align="center">

# DiffAny

**DiffAny — 任意文档与扫描件的精准差异校对**

*Diff anything. Native, offline, instant.*

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3%2B-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-orange.svg)](https://www.rust-lang.org/)
[![CI](https://github.com/wyjh233/diff-any/actions/workflows/ci.yml/badge.svg)](https://github.com/wyjh233/diff-any/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/wyjh233/diff-any?include_prereleases)](https://github.com/wyjh233/diff-any/releases)

支持 **PDF（文字层 + 高精度排版/图形微移 + 扫描件离线 PP-OCRv6）**、**图片**、**Word（`.docx` / `.doc`）**、**PowerPoint（`.pptx` / `.ppt`）**、**电子表格（`.xlsx` / `.xls` / `.ods` / `.csv`）**、**Markdown / HTML / 纯文本**，支持**任意跨格式互比**、**216 DPI 高精像素对比**、**文件夹递归批量比对**与 **Headless CLI / `git difftool`**。

<br/>

![DiffAny 实机演示：PDF 高敏感校对、高精度排版/公章微移与 216 DPI 像素对比](./assets/demo.gif)

</div>

---

## 界面预览

### PDF 高精度排版与图形微移校对（原位虚线幽灵框 + pt/mm 精确位移）
![PDF 高精度排版与公章微移校对](./assets/preview-precision.png)

### 216 DPI 严格像素对比（锁定绝对坐标 / 红蓝叠图 / 差异热区框 / 滑动卷帘）
![视觉像素级红蓝叠图](./assets/preview-pixel.png)

### 双栏 PDF 智能校对与高敏感风险标注
![双栏 PDF 智能对照](./assets/preview-pdf.png)

### 电子表格专业比对（主键列对齐 + 公式/计算值切换）
![电子表格主键列与公式比对](./assets/preview-table.png)

### 富文本结构化对比（自动换行、内联高亮与 Minimap 热力条）
![富文本结构化对比](./assets/preview-rich.png)

---

## 核心特性

### 全格式与跨格式互比
- **PDF**：矢量文字层精准坐标提取；支持一键开启 **「高精排版」** 检测亚毫米级文字/图片/矢量微移与样式微变；逐页自动识别扫描页/乱码页并切入本地 OCR，也可一键开启「强制 PP-OCRv6 识别」；支持加密 PDF 密码解锁、多栏 XY-Cut 阅读顺序重排与按需高清 LRU 渲染。
- **图片**：支持 `PNG / JPG / JPEG / WEBP / TIFF / BMP` 单图或多图合集 OCR 识别，并支持直接粘贴系统剪贴板截图（`Ctrl+Shift+1 / 2`）秒比。
- **Office 文档**：纯 Rust 原生解析 `.docx`、传统二进制 `.doc`、`.pptx`、`.ppt`，无需安装 Office/LibreOffice；对 `.docx` 额外深度提取批注（Comments）、脚注/尾注及 Word 未接受的修订删除痕迹（`w:delText`）。
- **电子表格**：支持 `.xlsx / .xls / .xlsm / .xlsb / .ods / .csv / .tsv`，提供专用工作表双栏差异视图，支持**点击列头设为自动主键列**对齐乱序行，以及**计算值 / 原始公式**一键切换比对。
- **纯文本与标记语言**：支持 Markdown、HTML（自动剥离 `<script>`/`<style>`）、TXT 及常见源码/配置文件，自动识别 UTF-8 / UTF-16 BOM / GB18030 中文编码。
- **任意跨格式对照**：可直接将 `.doc` / `.docx` / Markdown 与扫描版 `.pdf` 或手机拍摄图片交叉比对，双侧联动高亮跳转。

### 离线本地 PP-OCRv6 硬件加速引擎
- 基于 `ort`（ONNX Runtime 动态加载）与官方 **PP-OCRv6** ONNX 模型，100% 本地离线运行，保护法务、财务与商业机密文件不外泄。
- **三端硬件加速**：Windows 自动启用 **DirectML GPU**（支持 NVIDIA / AMD / Intel 显卡，无 GPU 自动回退 CPU），macOS 支持 **CoreML（Apple Neural Engine）**，Linux 使用多线程 CPU。
- **扫描件自适应纠偏**：动态 Batch REC 推理、0°/90°/180°/270° 页面方向自校准、±35° 整页倾斜自动拉直与旋转框双线性仿射裁剪。
- **本地 SHA-256 磁盘缓存 & 应用内模型管理**：二次打开同一扫描件毫秒级命中缓存；内置模型管理器支持一键在线下载与热切换 `PP-OCRv6 Tiny / Small / Medium`（支持官方 Hugging Face 与 `hf-mirror.com` 镜像切换）。

### PDF 高精度排版/图形微移与严格像素校对（双引擎）
- **对象级精确坐标差分（亚毫米级，零光栅化解析）**：
  - **文字微移与样式微变**：在已对齐的文字上精确比对浮点坐标，即使一字未改、仅位移 `0.3 pt`（≈ `0.11 mm`）或悄悄修改字号、字体、加粗/斜体与颜色，均可精准检出（采用基线底边校准，准确区分字号缩放与坐标位移）。
  - **图片 / 公章 / 矢量图形微移**：基于 `hayro-interpret` 渲染管线拦截提取每张嵌入图片与矢量路径的精确包围盒和跨 PDF 稳定内容指纹，精准区分**图片微移**、**图片缩放**、**图片替换**、**图片增删**与**矢量微移**，支持高密度矢量空间聚簇。
  - **原位虚线幽灵框 + 联动顺移防刷屏**：画布直接叠加对侧原位虚线幽灵框与 `Δx / Δy` 双单位（`pt` & `mm`）浮标；同页 ≥ 5 处元素共享相同平移向量（如页首删行导致全页顺移）时自动折叠为 1 条「联动平移」，避免误报刷屏。
  - **四档可调容差**：工具栏一键开启，设置中可切换 `0.3pt (0.11mm)` / `0.8pt (0.28mm)` / `1.5pt (0.53mm)` / `3.0pt (1.06mm)` 阈值与样式检测开关。
- **216 DPI 高精严格像素模式**：
  - 支持在标准扫描件配准模式（±24 px 自动配准）与 **高精 216 DPI + 锁定绝对坐标** 严格模式之间一键切换；
  - 结合 `4×4` 细粒度区域检出、**红蓝叠图**、**差异热区框**与**滑动卷帘对比**，连转曲文字、公章、签名、插图与 1~2 px 边缘偏移都能清晰捕捉。

### 面向真实校对场景的专业能力
- **抗噪忽略规则**：可视化设置页眉/页脚忽略比例（0%–35%）、局部页码范围（如左 P1-10 对比右 P2-11）、自动忽略独立页码行、自定义正则表达式忽略、全半角归一化、繁简体等价忽略（`fast2s`）。
- **段落移动识别 & 高敏感风险告警**：自动将整段挪动识别为蓝色「移动」块而非大段删增；自动对涉及**金额、日期、数字、否定词（不/不得/免/非/not 等）**的变更打上高敏感徽章并支持一键筛选。
- **文件夹递归批量比对**：拖入或选择两个文件夹自动递归扫描全部受支持文档，按变更数与高敏感数排序，点击任一文件直达双栏校对。
- **审阅工作流与交付级导出**：
  - 每条差异支持标记「已通过 / 需退回」、填写审阅备注并保存为 `.diffany` 工程会话文件，随时续接校对；
  - 一键导出 **单文件离线交互式 HTML5 报告**（内嵌差异页对比缩略图与筛选搜索）、**原生 ISO 32000 `/Highlight` 批注 PDF**、**结构化 JSON** 与 **双语 Markdown**。
- **原生体验**：支持明暗主题切换、中/英双语实时切换、右侧 Minimap 差异密度热力条、`Ctrl+F` 正文查找、`F7 / Shift+F7` 差异导航。

---

## 快速开始

### 1. 下载开箱即用便携包（推荐）
前往 [Releases](https://github.com/wyjh233/diff-any/releases) 下载对应平台压缩包（Windows 便携包已内置 DirectML 运行库、App-Local VC++ 运行库与 PP-OCRv6 Small 权重，解压双击 `diff-any.exe` 即可使用，无需安装任何运行环境）。

### 2. 命令行模式（Headless CLI）与 `git difftool`

```bash
# 查看全部命令行选项
diff-any --help

# 单文件/跨格式无头比对并导出单文件交互式 HTML 报告
diff-any --cli old.docx scanned_new.pdf --format html --out report.html

# 开启 PDF 高精度排版/图形微移校对（容差 0.5 pt ≈ 0.18 mm），用于印前与终稿排版回归检测
diff-any --cli v1.pdf v2.pdf --precision-layout --layout-tolerance 0.5 --format html --out precision_report.html

# 导出带原生 PDF 高亮批注的审阅 PDF（可在 Acrobat/Edge/Chrome 直接查看批注）
diff-any --cli v1.pdf v2.pdf --precision-layout --format pdf --out reviewed.pdf

# 忽略页眉页脚、页码与繁简体差异，用于 CI 检查（发现差异时退出码为 1）
diff-any --cli v1.pdf v2.pdf \
  --ignore-header 8 --ignore-footer 8 \
  --ignore-page-numbers --ignore-trad-simp \
  --format json --fail-on-diff

# 电子表格按 A 列主键对齐并比对原始公式
diff-any --cli budget_v1.xlsx budget_v2.xlsx --key-col 1 --table-formulas --format md

# 递归批量比对两个文件夹并生成 HTML 目录报告
diff-any --cli --dir ./docs_v1 ./docs_v2 --format html --out dir_report.html
```

**接入 `git difftool`（直接用 `git difftool` 校对仓库中的 PDF / Word / Excel 变更）：**

```bash
git config --global diff.tool diffany
git config --global difftool.diffany.cmd 'diff-any "$LOCAL" "$REMOTE"'
# 使用方式：
git difftool HEAD~1 HEAD -- contract.docx
```

---

## 从源码构建

需要 Rust 1.88+（Edition 2024）。

### Linux（Wayland / X11）

```bash
# Ubuntu / Debian 依赖示例
sudo apt-get install -y libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libvulkan-dev libfontconfig1-dev libxcb1-dev libxcb-xkb-dev

# 默认 Wayland 构建（如需同时启用 X11，追加 --features x11）
cargo build --release
```

### Windows（MSVC）

```powershell
cargo build --release
```

### macOS（Apple Silicon / Intel）

```bash
cargo build --release
```

### 准备本地 OCR 运行库与模型（源码开发时）
源码仓库不包含大体积 `.onnx` 模型权重与 ONNX Runtime 动态库：
1. 将对应平台的 ONNX Runtime 动态库（`onnxruntime.dll` / `libonnxruntime.so` / `libonnxruntime.dylib`）放至可执行文件同目录或 `runtime/{windows,linux,macos}/`（或设置环境变量 `ORT_DYLIB_PATH`）；
2. 启动软件后点击右上角 **OCR 模型管理（CPU 图标）** 一键在线下载 `PP-OCRv6 Small`（或手动将 `det.onnx` / `rec.onnx` / `rec.yml` 放入 `models/` 目录）。

---

## 项目结构

```text
src/
├── main.rs               # 桌面 GUI 与 Headless CLI 双模式入口
├── cli.rs                # 命令行解析、目录批处理与 git difftool 支持
├── i18n.rs               # 中/英双语国际化
├── session.rs            # .diffany 审阅会话持久化（结论与备注）
├── clipboard.rs          # 跨平台图像/文本剪贴板读写
├── model_manager.rs      # PP-OCRv6 模型目录、热切换与流式在线下载
├── ocr/                  # PP-OCRv6 引擎（动态 Batch、倾斜/旋转纠偏、SHA-256 缓存）
├── doc/                  # 多格式解析层（PDF/图片/DOCX/DOC/PPT/Excel/CSV/MD/HTML/TXT + XY-Cut）
├── diff/                 # 跨格式文本 Diff、PDF 高精度微移/样式引擎、表格/高精像素/目录 Diff
├── export/               # HTML5 单文件报告、原生 PDF 批注、JSON、Markdown 导出
└── ui/                   # GPUI Kit 桌面界面（视觉/富文本/表格/文本/像素/目录视图 + Minimap）
```

---

## 开源许可证

本项目基于 **[GNU General Public License v3.0 or later (GPL-3.0-or-later)](./LICENSE)** 开源。

根据 GNU GPLv3 第 7 条附加许可说明（见 [src/main.rs](./src/main.rs)），允许将本程序与 ONNX Runtime、DirectML、CoreML、Microsoft Visual C++ App-Local 运行库以及兼容的第三方 OCR 模型权重链接、组合或打包分发。第三方模型与运行库各自遵循其原始许可证（PP-OCRv6：Apache-2.0；ONNX Runtime：MIT；DirectML / VC++ CRT：Microsoft Redistributable）。
