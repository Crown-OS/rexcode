# Rexcode

在本地管理你的编码 agent（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Oh My Pi、Antigravity、Muse Code、fx），也可以打开多设备同步。

*[English](README.md) | 简体中文 | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Rexcode 桌面应用](docs/media/readme/app-screenshot.jpg)

## 桌面应用

从 [GitHub Releases](https://github.com/Crown-OS/rexcode/releases/latest) 下载对应平台的最新版本：

- **macOS**（Apple 芯片，macOS 13+）— `rexcode-<version>-macos-arm64.dmg`
- **Windows** — `rexcode-<version>-windows-x86_64-setup.exe`
- **Linux** — `rexcode-<version>-linux-<arch>.tar.gz`，解压后运行里面的 `install.sh`

不用账号，也不用联网，会话就存在这台设备上。桌面应用基于 [zgx](https://zgx.zeron.sh) 构建（原生 Rust 与支持热重载的 Luau 界面，支持插件、模板和主题），并会自动更新。

## 无界面运行（CLI）

适用于服务器等没有显示器的机器，比如在你合上笔记本之后继续跑 agent 的 VPS。仅支持 Linux：

```bash
curl -fsSL https://rexcode.invalid/install.sh | sh
rexcode status
```

安装脚本会把引擎作为后台服务拉起来，重启之后也会自己回来。

```bash
rexcode status      # 查看本地/同步模式和引擎状态
rexcode update      # 更新到最新版本
rexcode daemon start|stop|restart|status
```

## 多设备同步（可选）

登录后，可以在一台设备上起 agent，换另一台设备接着看、接着操作：

```bash
rexcode daemon stop
rexcode login        # 或者 rexcode logout 切回纯本地模式
rexcode daemon start
```

登录同一账号的设备可以读写彼此工作区里的文件，所以只登录你信任的设备。已有的本地会话不会被上传。

---

想参与开发，或者好奇它怎么跑起来的？[Ask DeepWiki](https://deepwiki.com/Crown-OS/rexcode)，阅读 [ARCHITECTURE.md](ARCHITECTURE.md)，或查看 [CONTRIBUTORS.md](CONTRIBUTORS.md) 和 [apps/zgx/README.md](apps/zgx/README.md)。

采用 [MIT License](LICENSE)。
