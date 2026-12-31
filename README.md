# mtable

简体中文 · [English](README.en.md)

[![主分支构建](https://github.com/fhawktuo/mtable/actions/workflows/release.yml/badge.svg?branch=main&event=push)](https://github.com/fhawktuo/mtable/actions/workflows/release.yml?query=branch%3Amain)
[![最新正式版](https://img.shields.io/github/v/release/fhawktuo/mtable)](https://github.com/fhawktuo/mtable/releases/latest)
[![Apache-2.0](https://img.shields.io/github/license/fhawktuo/mtable)](LICENSE)

mtable 是一款可自托管的开源多维表格，适合家庭和小团队共同管理任务、订单和账目。

同一张任务表，可以用网格批量录入，用看板跟进状态，用日历查看截止日期。关联客户、商品和订单后，还可以在仪表盘里按月汇总销售额。

[在线体验](https://fhawktuo.github.io/mtable/) · [快速开始](#快速开始) · [发行版](docs/发布.md) · [使用示例](docs/使用示例.md) · [部署与升级](docs/部署.md) · [常见问题](docs/FAQ.md) · [本地开发](#本地开发) · [接口文档](docs/README.md#接口)

![mtable 操作演示，从任务网格切换到看板、甘特图和家庭仪表盘](docs/shots/mtable-tour.gif)

[试试春日市集任务表](https://fhawktuo.github.io/mtable/)。修改一条任务的状态，切换到看板拖动卡片，再点统计条查看对应任务。这个独立示例使用虚构数据，刷新即重置。上方动图录自完整应用。

## 快速开始

### 直接使用已发布镜像

在装有 Docker Compose v2、curl 和 OpenSSL 的 Linux 主机上执行。只需下载[一份 Compose 文件](compose.release.yml)，无需克隆或编译。下面以首次安装 `v0.1.0` 为例。安装前请查看[最新正式版](https://github.com/fhawktuo/mtable/releases/latest)与[未发布变更](CHANGELOG.md)，将版本号换成选定的正式标签。

```sh
mkdir mtable && cd mtable && (
  set -eu
  curl -fL https://raw.githubusercontent.com/fhawktuo/mtable/main/compose.release.yml -o compose.yml
  umask 077
  printf 'MT_VERSION=v0.1.0\nPOSTGRES_PASSWORD=%s\n' "$(openssl rand -hex 24)" > .env
  docker compose up -d --wait
  curl -fsS http://127.0.0.1:8180/readyz
)
```

打开 [http://127.0.0.1:8180](http://127.0.0.1:8180)，为首位管理员设置邮箱、姓名和密码。创建一个数据空间和一张表，添加「状态」单选字段，再新建按状态分组的看板。

- 新安装默认只允许本机访问。首次设置完成前不要开放外部访问。远程主机的访问方法见[常见问题](docs/FAQ.md)。
- 保管好 `.env`。数据库和附件分别保存在命名卷中。停止服务用 `docker compose down`，保留卷时不要加 `-v`。已有实例请沿用原项目名和卷，先读[部署与升级](docs/部署.md)。
- 不使用 Docker 时，可下载内置网页的 Linux amd64 或 arm64 [单文件程序](docs/发布.md#使用单文件程序)，自行准备 PostgreSQL 16。

### 从源码构建

在克隆的仓库根目录执行以下命令。源码模式与上面的镜像模式默认使用同一应用端口，选择其中一种即可。

```sh
test -f .env || cp .env.example .env
docker compose up -d --build
docker compose ps
```

示例密码仅供本地体验。旧版 `.env` 中纯数字的 `MT_HTTP_PORT=8180` 会按 Docker 默认地址发布。对外开放前请检查端口绑定和[部署配置](docs/部署.md)。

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

[变更记录](CHANGELOG.md) · [路线图](ROADMAP.md) · [社区行为准则](CODE_OF_CONDUCT.md)

- [贡献指南](CONTRIBUTING.md)介绍本地测试、浏览器回归和依赖更新流程。
- [项目结构](docs/README.md#项目结构)列出 Rust 各组件、前端和数据库迁移的入口。
- 涉及安全或隐私的问题请按[安全反馈说明](SECURITY.md)私下报告。

## 许可证

mtable 的原创代码和文档采用 [Apache-2.0](LICENSE) 许可，允许商用、修改和再分发。请同时查看[版权声明](NOTICE)与[第三方许可](THIRD_PARTY_NOTICES.txt)。
