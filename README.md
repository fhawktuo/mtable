# mtable

[![主分支构建](https://github.com/fhawktuo/mtable/actions/workflows/release.yml/badge.svg?branch=main&event=push)](https://github.com/fhawktuo/mtable/actions/workflows/release.yml?query=branch%3Amain)
[![最新正式版](https://img.shields.io/github/v/release/fhawktuo/mtable)](https://github.com/fhawktuo/mtable/releases/latest)
[![Apache-2.0](https://img.shields.io/github/license/fhawktuo/mtable)](LICENSE)

mtable 是一款可自托管的开源多维表格，适合家庭和小团队共同管理任务、订单和账目。

同一张任务表，可以用网格批量录入，用看板跟进状态，用日历查看截止日期。关联客户、商品和订单后，还可以在仪表盘里按月汇总销售额。

[快速开始](#快速开始) · [发行版](docs/发布.md) · [使用示例](docs/使用示例.md) · [部署与升级](docs/部署.md) · [开发](#本地开发) · [接口文档](docs/README.md#接口) · [参与贡献](CONTRIBUTING.md) · [Apache-2.0](LICENSE)

![按任务状态分组的网格，显示负责人、截止日期和预算](docs/shots/m2-grid.png)

## 快速开始

[GitHub Releases](https://github.com/fhawktuo/mtable/releases/latest) 提供 Linux amd64 和 arm64 单文件程序，也可以使用 `ghcr.io/fhawktuo/mtable` 的版本镜像。下载、校验和 Compose 配置见[发行版指南](docs/发布.md)。

在已安装 Docker 和 Docker Compose v2 的机器上，将源码下载或克隆到本地，进入仓库根目录。以下命令从源码构建应用，并启动 PostgreSQL 16。

```sh
test -f .env || cp .env.example .env
docker compose up -d --build
docker compose ps
```

1. 等数据库和应用启动。可用 `curl -fsS http://127.0.0.1:8180/readyz` 确认服务就绪。若启动失败，查看 `docker compose logs --tail=100 app db`。
2. 打开 [http://127.0.0.1:8180](http://127.0.0.1:8180)，为首个管理员设置邮箱、姓名和密码。**完成首次设置前，请保持服务仅本机可访问。**
3. 创建一个 Base 和一张表，添加「状态」单选字段，录入几条记录。新建按「状态」分组的看板，拖动卡片就能更新网格中同一条记录。

新安装默认只在本机发布应用端口。已有 `.env` 中的纯数字 `MT_HTTP_PORT=8180` 仍按 Docker 的默认地址发布，通常允许从其他网卡访问。示例密码仅供本地体验。对外开放前请阅读[部署指南](docs/部署.md)。

用 `docker compose down` 停止服务并保留数据卷。再次运行 `docker compose up -d` 即可启动。请勿在需要保留数据时加 `-v`。

## 主要功能

| 工作场景 | 可用功能 |
| --- | --- |
| 整理数据 | 从 Excel 粘贴、批量编辑、导入导出、跨表关联、公式、查找、汇总和条件汇总 |
| 跟进工作 | 网格、看板、画册、日历、甘特、表单，支持筛选、分组和排序 |
| 协作与分享 | 成员邀请、权限、评论与提及、实时编辑提示、变更历史、公开表单和只读链接 |
| 分析与通知 | 仪表盘、联动筛选、日报、自动化、Webhook、邮件和设备推送 |
| 接入其他工具 | REST API、按 Base 生成的 OpenAPI 文档、MCP、LDAP 和 S3 兼容存储 |

[浏览更多截图与操作示例](docs/使用示例.md) · [查看功能设计与接口索引](docs/README.md)

## 本地开发

后端使用 Rust 1.89 及以上版本和 PostgreSQL 16。前端推荐 Node.js 24 和 pnpm 10.31.0。以下命令使用 [`.env.example`](.env.example) 的默认值。

**只看界面**时，可直接运行带内存演示数据的预览，重启预览服务会重置演示数据。

```sh
pnpm --dir web install --frozen-lockfile
pnpm --dir web dev:mock
```

**联调前后端**时，先停掉演示预览。如果已经启动了上面的 Compose 应用，可以直接使用下方的 Compose 代理命令，无需再起一个服务进程。

```sh
# 终端一，运行数据库和本机 Rust 服务
test -f .env || cp .env.example .env
docker compose up -d --wait db
SQLX_OFFLINE=true cargo run --locked -p mt-server
```

```sh
# 终端二，打开 Vite 输出的地址，默认将 /api 代理到本机 8080
pnpm --dir web install --frozen-lockfile
pnpm --dir web dev
```

连接 Compose 中的应用时，改用 `MT_API_TARGET=http://127.0.0.1:8180 pnpm --dir web dev`。其他后端地址也可用 `MT_API_TARGET` 指定。

`pnpm --dir web build` 生成 `web/dist`，包括独立的日报页面。默认 Cargo 构建从这个目录托管网页。GitHub 发行版直接内置网页和日报资源。PDF 日报另需 Chromium 和中文字体。

## 参与项目

- [贡献指南](CONTRIBUTING.md)介绍本地测试、浏览器回归和依赖更新流程。
- [项目结构](docs/README.md#项目结构)列出 Rust 各组件、前端和数据库迁移的入口。
- 涉及安全或隐私的问题请按[安全反馈说明](SECURITY.md)私下报告。

## 许可证

mtable 的原创代码和文档采用 [Apache-2.0](LICENSE) 许可，允许商用、修改和再分发。请同时查看[版权声明](NOTICE)与[第三方许可](THIRD_PARTY_NOTICES.txt)。
