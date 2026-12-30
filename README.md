# SwitchHosts Native

用 Rust + Slint 原生实现的 SwitchHosts 替代品。原版基于 Electron，磁盘与内存占用偏高；本项目为单一原生 exe，启动快、常驻内存低，并常驻系统托盘。

![平台](https://img.shields.io/badge/platform-Windows-blue)
![版本](https://img.shields.io/badge/version-1.0.0-green)

## 特性

- **原生轻量**：Rust + Slint（UI 即时编译为原生代码），无 Electron / 无浏览器内核，单 exe 约 10 MB
- **一键切换**：侧边栏方案开关，编辑已启用方案后自动应用（约 500ms 防抖）
- **系统托盘**：关闭窗口仅隐藏到托盘，左键/双击托盘图标恢复窗口，右键菜单「打开主窗口 / 退出」
- **UAC 优化**：启动时一次性提权（管理员运行），之后切换方案不再反复弹窗
- **一级目录分组**：支持将方案归入目录，目录级开关可批量开/关目录下所有方案
- **备份与 Diff**：每次写入系统 Hosts 前自动备份；备份列表支持左右分栏高亮对比（红=删除，绿=新增），可一键还原
- **原生格式导入/导出**：JSON 文件完整保留方案、目录结构与回收站
- **不破坏 Hosts 其他内容**：仅托管自己标记区间内的内容，保留手工维护的条目

## 下载与安装

1. 前往 [Releases](../../releases) 下载 `SwitchHostsNative.zip`
2. 解压到任意目录，双击 `SwitchHostsNative.exe` 运行
3. 首次启动会弹出一次 UAC 授权，用于写入系统 Hosts 文件

支持 Windows 10 / 11（x64）。

## 使用说明

| 操作 | 方式 |
| --- | --- |
| 新建方案 | 工具栏「+」，或侧边栏空白处右键 |
| 新建目录 | 侧边栏空白处右键 →「新建目录」 |
| 移动方案到目录 | 方案右键 →「移动到目录」 |
| 切换方案 | 点击方案行右侧开关；同目录多方案可叠加启用 |
| 编辑内容 | 右侧编辑器修改后，若方案已启用会自动重新应用 |
| 删除方案 | 方案右键 →「移到回收站」，可在回收站恢复或彻底删除 |
| 查看改动 | 选项 →「查看备份」→「对比」，可还原任意历史备份 |
| 导入/导出 | 工具栏按钮，文件为原生 JSON 结构（保留目录） |

## 数据位置

| 内容 | 路径 |
| --- | --- |
| 配置数据 | `%APPDATA%\SwitchHostsNative\switches.json` |
| Hosts 备份 | `%APPDATA%\SwitchHostsNative\backup\` |
| 系统 Hosts | `%SystemRoot%\System32\drivers\etc\hosts` |

## 常见问题

**每次切换都弹 UAC？**
程序启动时会自动请求一次管理员权限；若你在启动时取消了授权，之后的每次写入会按需弹出提权确认。也可以直接以管理员身份创建快捷方式。

**不想以管理员运行？**
添加启动参数 `--no-elevate`（或设置环境变量 `SWITCHHOSTS_NATIVE_NO_ELEVATE=1`）跳过启动提权，改为写入时按需提权。

**关闭按钮是退出吗？**
不是。关闭仅隐藏到系统托盘，进程继续驻留以便快速切换；真正退出请右键托盘图标 →「退出」。

## 从源码构建

需要 Rust 工具链（GNU toolchain 构建需 MSYS2 提供 `dlltool`/`windres`）：

```bash
# Windows + GNU toolchain
PATH="/c/msys64/mingw64/bin:$PATH" cargo build --release
```

产物位于 `target/release/SwitchHostsNative.exe`。

## 技术栈

- [Rust](https://www.rust-lang.org/) — 核心逻辑与 Win32 集成（windows-sys）
- [Slint](https://slint.dev/) — 原生 UI 框架
- [serde](https://serde.rs/) / serde_json — 数据存储与导入导出
- [rfd](https://crates.io/crates/rfd) — 原生文件对话框

## License

MIT
