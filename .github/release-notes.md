## 容器镜像

```sh
docker pull {image}:{tag}
```

Docker 会自动选择 Linux amd64 或 arm64。需要固定部署内容时，可使用 `{image}@{digest}`。

## 单文件程序

- [Linux amd64（x86_64）](https://github.com/{repo}/releases/download/{tag}/mtable-linux-amd64.tar.gz)
- [Linux arm64（aarch64）](https://github.com/{repo}/releases/download/{tag}/mtable-linux-arm64.tar.gz)

将对应平台的压缩包和 [SHA256SUMS](https://github.com/{repo}/releases/download/{tag}/SHA256SUMS) 保存在同一目录，运行 `sha256sum --ignore-missing -c SHA256SUMS`。每个文件都附带同名的 `.sigstore.json` 签名包。请按[验签与来源核对指南](https://github.com/{repo}/blob/{tag}/docs/发布.md#验签与来源核对)检查来源后再使用。

程序内置前端、日报资源和数据库迁移，支持 Ubuntu 22.04、Debian 12 或更新的兼容 glibc 环境。

## 软件物料清单

每个架构提供单文件程序和容器镜像各一份 [CycloneDX 1.6 清单](https://github.com/{repo}/blob/{tag}/docs/发布.md#软件物料清单)，均附带 SHA-256 校验、签名和来源证明。

- amd64 · [程序](https://github.com/{repo}/releases/download/{tag}/mtable-linux-amd64.cdx.json) · [镜像](https://github.com/{repo}/releases/download/{tag}/mtable-image-amd64.cdx.json)
- arm64 · [程序](https://github.com/{repo}/releases/download/{tag}/mtable-linux-arm64.cdx.json) · [镜像](https://github.com/{repo}/releases/download/{tag}/mtable-image-arm64.cdx.json)

## 部署与升级

新安装可使用[独立 Compose 文件](https://github.com/{repo}/blob/{tag}/compose.release.yml)，把 `MT_VERSION` 设为 `{tag}`。

- 准备 PostgreSQL 16，持久化数据库和附件目录。首次管理员设置完成前，只允许本机访问。
- 升级前备份数据库和附件，阅读[部署与升级指南](https://github.com/{repo}/blob/{tag}/docs/部署.md)。
- 日报 PDF 依赖 Chromium、中文字体和可用的浏览器沙箱。镜像已包含浏览器和字体。部署后运行 `docker compose exec app mtable check-report` 或 `./mtable check-report` 检查。

[发行版指南](https://github.com/{repo}/blob/{tag}/docs/发布.md) · [本版本提交记录](https://github.com/{repo}/commits/{tag})
