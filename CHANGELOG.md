# 变更记录

下方只把带正式版本标签的内容列为已发布。下载请以 [GitHub Releases](https://github.com/fhawktuo/mtable/releases) 为准。

## [尚未发布](https://github.com/fhawktuo/mtable/compare/v0.1.0...main)

### 依赖与兼容性

- 更新 `time` 至 0.3.55 和 `calamine` 至 0.41.0。Excel 导入导出统一使用 `zip` 9.9.0，保留形如 `_x000D_` 的原始文字。
- SQLx 只为 PostgreSQL 启用类型与迁移支持，移除锁文件中未启用的 MySQL、SQLite 驱动和间接依赖 `rsa`。
- 截至上述改动，没有新增数据库迁移。已有部署可沿用原配置，独立 Compose 示例面向新安装。

### 分发与协作

- 加入发行标签检查、文件与镜像签名、来源证明和按架构生成的 CycloneDX 清单。这些产物从后续正式版开始提供。
- 为依赖更新生成第三方声明补丁。拆分前端构建与预览测试，复用依赖缓存。
- 提供独立镜像部署文件、中英文入门指南、浏览器交互示例和问题反馈模板。

## [v0.1.0](https://github.com/fhawktuo/mtable/releases/tag/v0.1.0) · 2026-12-30

首个 GitHub 公开发行版，支持 PostgreSQL 16，提供 Linux amd64、arm64 单文件程序、SHA-256 校验文件和 GHCR 多架构镜像。包含网格、多视图、仪表盘、自动化、协作及接口功能。
