# 输入法光标（Zephin 插件）

- 插件 ID：`com.zephin.inputtip-cursor` · 版本：`1.0.1`
- 从 Zephin 安装：在「插件市场 → 社区下载」粘贴 `https://github.com/zzp1o3/zephin-plugin-inputtip`，或下载本仓库 Latest Release 的 `zephin-plugin-inputtip-1.0.1-windows-x64.zip` 离线安装。

按当前输入法状态（大写锁定 > 中文 > 英文）把 17 个系统光标角色替换为对应素材目录里的 `.cur` / `.ani` 文件；
停用或退出时通过 `SystemParametersInfo(SPI_SETCURSORS)` 让 Windows 按注册表重载用户原本的光标方案。

## 内置素材

内置三套来自用户 PowerToys「输入法光标」设置的光标（Bibata-Modern 24px）：

| 状态 | 子目录 |
|---|---|
| 中文输入 | `绿色-24px` |
| 英文输入 | `蓝色-24px` |
| 大写锁定 | `红色-24px` |

安装后即启用，无需额外配置；也可以在插件设置页改素材根目录与三个状态的子目录或绝对路径。
三个相对子目录输入框右侧有「打开相对素材根目录文件夹」图标按钮，点击直接用资源管理器打开当前素材根目录
（未设置 `cursor_root` 时为插件内置 `assets/cursors`）。

## 插件规范

- 清单：`zephin-plugin.json`（`api_version: 1`）
- 协议：stdin/stdout JSON Lines（JSON-RPC 2.0）
- 命令：`restore`（立即还原系统光标）、`open_cursor_root`（打开素材根目录）；命令行 `--selftest` / `--apply CN|EN|Caps` / `--restore` 供排障
- 插件代码：Rust，位于 Zephin 仓库 `plugins-src/inputtip-cursor`

## 更新记录

- **v1.0.1**：更新 README 文档说明，验证 Zephin 插件市场的在线检查更新 / 更新流程。
