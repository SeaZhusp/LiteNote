<!-- markdownlint-disable -->

<div align="center">

<img src="./src-tauri/icons/icon.png" width="120" alt="轻签图标">

# 轻签 LiteNote

轻量、可定制的本地待办桌面小部件<br>
基于 Tauri 2 + React 构建

[反馈问题](https://github.com/SeaZhusp/LiteNote/issues) · [下载最新版](https://github.com/SeaZhusp/LiteNote/releases)

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
![React 19](https://img.shields.io/badge/React-19-blue?logo=react)
![Tauri v2](https://img.shields.io/badge/Tauri-v2-%2324C8D8?logo=tauri)
![Rust Edition 2021](https://img.shields.io/badge/Rust-2021-%23000000?logo=rust)

</div>

---

## 为什么选择轻签

很多待办工具功能越堆越多，体积也越来越大，并不适合「贴在桌面、随手记一笔」。轻签只做一件事：把待办放在你眼前。

- 数据默认保存在本机 SQLite，不登录、不依赖云端
- 无边框透明面板，常驻桌面，一键唤出或隐藏
- 托盘常驻，支持多个命名清单与窗口位置恢复
- 可选 WebDAV 同步，在没有云端需求时完全离线

## 功能一览

### 待办管理

- **本地待办** — SQLite 存储，支持新建、编辑、完成、删除和清空已完成，删除操作带二次确认
- **重要程度与置顶** — 普通 / 注意 / 重要 / 紧急四档（“普通”为无强调色），可置顶关键事项
- **截止时间与循环** — 支持今天 / 明天 / 本周末等快捷截止日期；循环支持每天、每周（多选星期）、每月（多选日期）并指定时间，到期自动进入下一轮
- **提醒** — 提前量 1–1440 分钟（默认 15 分钟），可选右上角弹窗或系统通知；弹窗不抢焦点，支持「我知道了」与 5 / 10 / 15 / 30 分钟及自定义「稍后提醒」
- **备注与进度** — 每条待办可添加备注和 0–100% 进度，列表中直接显示进度标签

### 视图与效率

- **进行中 / 已完成** — 已完成待办默认按周分组，每周从周一到周日，可单独折叠。开启优先级排序后，整周按优先级从高到低排列，同级按完成时间倒序。关闭优先级排序后按完成时间倒序。在「设置 → 常规」关闭「已完成按周分组」可恢复今天、近 3 天、近 7 天、近 30 天和更早的分组。
- **周日历** — 周一到周日的日历条，可切换周次、点击日期筛选当天待办；红点表示有截止任务，橙点表示逾期任务
- **拖拽操作** — 拖拽排序；把待办拖到日历日期上即可设置截止时间（循环待办不支持拖到日历改日期）
- **复制与移动** — 可将待办复制到指定日期，或右键移动到其他清单。Windows 完整模式下，可以把进行中或已完成的待办拖到另一个清单窗口，等窗口高亮后松手。按 `Esc` 或在清单窗口外松手可取消。
- **专注模式** — 只显示未完成事项的极简悬浮窗，按条数自动调整高度，可随时切回完整模式

### 清单与窗口

- **多个桌面清单** — 点击窗口左上角清单名打开下拉列表：切换清单、行内重命名或删除；删除空清单会直接确认，删除有待办的清单才需要选择接收方。托盘「清单管理」也可新建、显示或删除清单
- **窗口恢复** — 重启后恢复上次显示的清单窗口及其位置；窗口被拖到屏幕外时会自动回到可见区域
- **托盘常驻** — 左键单击/双击托盘图标恢复窗口；托盘菜单可切换显示、专注/完整模式、窗口置顶和退出。macOS 下重新打开应用也会恢复窗口
- **桌面小部件体验** — 无边框透明面板、毛玻璃效果、面板透明度可调、窗口置顶、锁定防误拖、关闭即隐藏到托盘
- **时钟与农历** — 大字号时钟 + 农历 + 日期 + 星期，默认折叠，可在设置中开启

### 数据与同步

- **WebDAV 同步** — 内置坚果云预设。自动同步和「立即同步」都合并清单、待办与删除记录，每台设备只上传自身的快照。新版 Windows 首次同步可导入现有 `.v2.json` 备份。与 Android 同步时，两端使用同一服务器、账号和远端路径。
- **导出待办** — 一键把当前清单导出为 txt，未完成与已完成分区列出

### 个性化

- **主题与外观** — 毛玻璃 / 深色 / 浅色三套主题；可设置自定义背景图片、面板透明度（15%–100%）
- **快捷键** — 显示/隐藏窗口、专注模式、窗口置顶均可自定义，留空即禁用。Windows 上仅显示/隐藏窗口全局生效
- **内嵌设置** — 常规、快捷键、同步三个分页都在主窗口内完成；支持语言（跟随系统 / 简体中文 / English）与开机启动
- **跨平台** — Windows（NSIS 安装包 + 绿色便携版）与 macOS（`.app` / `.dmg`）

## 快速上手

1. 在窗口底部点击「添加」新建待办，右键待办可设置颜色、截止时间、循环、备注与进度、复制或移动
2. 点击左上角清单名，在下拉列表里切换 / 新建 / 重命名 / 删除清单
3. 点击托盘图标显示窗口；托盘菜单可快速切换模式和清单
4. 在设置里调整主题、背景、透明度、提醒方式、语言和快捷键

默认状态：主题为毛玻璃，面板透明度 88%，提醒为弹窗且提前 15 分钟，时钟与周日历默认折叠，开机自启默认开启，语言跟随系统。

### 默认快捷键

| 功能 | Windows / Linux | macOS |
| --- | --- | --- |
| 显示 / 隐藏窗口 | `Ctrl+Shift+L` | `⌘+Shift+L` |
| 专注 / 完整模式 | `Ctrl+Shift+F` | `⌘+Shift+F` |
| 窗口置顶 | `Ctrl+Shift+P` | `⌘+Shift+P` |

<p align="center">
  <img src="docs/images/main.png" width="32%" alt="毛玻璃主窗口">&nbsp;
  <img src="docs/images/maoboli.png" width="32%" alt="毛玻璃效果">&nbsp;
  <img src="docs/images/qianse.png" width="32%" alt="浅色主题">&nbsp;
</p>

## 应用场景

- 桌面常驻的轻量待办清单
- 游戏、看视频或工作时随手记一笔，或用专注模式只看当前事项
- 周期性提醒事项（每天喝水、每周例会、每月还款等）
- 有截止时间的事项提醒（弹窗 / 系统通知）
- 多设备之间通过坚果云（WebDAV）同步待办

## 下载安装

前往 [GitHub Releases](https://github.com/SeaZhusp/LiteNote/releases) 下载最新版本。

> **Windows 用户注意：** 部分精简版 / 企业版 Windows 10 可能缺少 WebView2 运行时。安装包不会自动安装该运行时，若启动失败，请手动安装 [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)。

## 从源码构建

### 环境要求

- [Node.js](https://nodejs.org/) 20.19+ 或 22.12+，以及 [pnpm](https://pnpm.io/)
- [Rust](https://www.rust-lang.org/tools/install) stable
- Tauri CLI 2（通过 `pnpm tauri` 调用，无需单独安装）

**Windows 额外需要：** Microsoft C++ Build Tools (MSVC) + Windows SDK

**macOS 额外需要：** Xcode Command Line Tools

### 步骤

```bash
git clone https://github.com/SeaZhusp/LiteNote.git
cd LiteNote

pnpm install

# 开发模式（Tauri + 前端热更新）
pnpm tauri dev

# 仅前端预览（无 Tauri API）
pnpm dev

# 构建安装包
pnpm tauri build
```

构建产物位于 `src-tauri/target/release/bundle/`。

## Star History

[![Star History Chart](https://api.star-history.com/svg?repos=SeaZhusp/LiteNote&type=Date&legend=top-left)](https://star-history.com/#SeaZhusp/LiteNote&Date)

## 贡献

欢迎通过 [Issue](https://github.com/SeaZhusp/LiteNote/issues) 反馈问题或提交 Pull Request。

## 许可证

本项目采用 [MIT](LICENSE) 许可证。
