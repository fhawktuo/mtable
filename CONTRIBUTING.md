# 参与 mtable

请遵循[社区行为准则](CODE_OF_CONDUCT.md)。欢迎提交使用反馈、文档修正、测试和代码改进。报告问题时请附版本、环境、最小复现步骤、预期结果与实际结果。截图和示例数据请先脱敏。涉及安全问题请使用[私密反馈流程](SECURITY.md)。

## 开发准备

1. 按 [README](README.md#本地开发) 准备工具链和依赖，阅读[项目结构](docs/README.md#项目结构)。请使用单独的开发数据库。
2. 从当前主分支创建工作分支。可以用 `git config --local core.hooksPath .githooks` 启用[提交前检查](.githooks/pre-commit)，检查 Rust 格式与前端类型。
3. 接口变更请同步更新[接口合同](docs/README.md#接口)和前后端测试。改动数据库结构请新增迁移，保持已有文件的校验值不变。修改 SQLx 查询后，连接已迁移的开发库更新并提交[离线缓存](.sqlx/README.md)。
4. 提交 PR 时说明要解决的问题、修改范围和实际执行的测试。涉及界面时请附示例图，涉及升级时请说明兼容性和回退方法。请勿提交本机配置、凭据、数据库文件或构建产物。

## 持续集成

向 `main` 提交 PR 或推送提交后，[构建与发布](.github/workflows/release.yml) 会调用 [CI](.github/workflows/ci.yml)。可在 GitHub Actions 里单独运行 CI，或用 `gh workflow run ci.yml --ref 分支名` 测试已推送的分支。

| 任务 | 检查内容 |
| --- | --- |
| `web` | 前端类型检查、构建与体积限制、第三方声明及组件清单 |
| `preview` | 前端 lint、单元测试、浏览器布局与中英文静态演示 |
| `backend` | Rust 格式、Clippy、整个工作区的测试，包括 PostgreSQL 集成和 MinIO 存储测试 |
| `e2e` | 使用本次构建的前端和真实后端，在两个独立的 PostgreSQL 空库中运行核心与扩展浏览器回归 |

`web`、`preview` 和 `backend` 并行执行，`e2e` 在网页构建完成后启动。CI 使用临时服务，不需要配置部署凭据。单独运行 CI 只做检查。双架构构建与版本发布的触发条件见[发行版指南](docs/发布.md#维护者发布流程)。

## 测试

以下命令使用示例配置。在仓库根目录执行，测试会写入数据。`TEST_DATABASE_URL` 默认指向本机 55432 端口的 `mtable_test`，可用同名环境变量覆盖。库名必须以 `_test` 结尾。

```sh
docker compose up -d --wait db
docker compose exec db createdb -U mtable mtable_test  # 只需建一次
cargo fmt --all -- --check
SQLX_OFFLINE=true cargo clippy --locked --workspace --all-targets -- -D warnings
SQLX_OFFLINE=true cargo test --locked --workspace
```

`SQLX_OFFLINE=true` 仅用于编译时读取查询缓存，运行集成测试仍需数据库。若要覆盖 S3 存储合同，可启动开发用 MinIO，再将测试指向专用桶。

```sh
docker compose --profile minio up -d minio
MT_TEST_S3_ENDPOINT=http://127.0.0.1:9000 MT_TEST_S3_BUCKET=mtable-test \
MT_TEST_S3_ACCESS_KEY_ID=mtable MT_TEST_S3_SECRET_ACCESS_KEY=mtablesecret \
SQLX_OFFLINE=true cargo test --locked -p mt-storage
```

前端构建包含类型检查、主应用和日报页面。体积检查读取构建产物。

```sh
pnpm --dir web install --frozen-lockfile
pnpm --dir web lint
pnpm --dir web test
pnpm --dir web build
pnpm --dir web test:bundle
```

## 浏览器回归

本机需要 Chrome 或 Chromium，必要时通过 `CHROME` 指定可执行文件。先用 `node web/scripts/ci-layout.mjs` 验证布局。[端到端脚本](scripts/ci-e2e.sh) 会启动真实服务，验证登录、表格、协作、导入导出、附件和权限等功能。每次运行请使用专用空库，并确保 8199 端口可用。

```sh
docker compose exec db createdb -U mtable mtable_ci_test
DATABASE_URL=postgres://mtable:mtable@127.0.0.1:55432/mtable_ci_test bash scripts/ci-e2e.sh
```

脚本会构建前后端并在测试结束后关闭服务。已构建前端时可设 `SKIP_WEB_BUILD=1`。测试库由调用方管理，再次运行时请换一个新的空库。

默认分组验证核心操作。扩展分组覆盖撤销、公式、格式化、视图、导出、表单和千行窗口等场景。并行运行时，两组共用同一个二进制文件，各自使用独立的空库、端口、存储和浏览器目录。任一组失败，整个 E2E 任务失败。

本地设置 `MT_E2E_EXTENDED=1` 可在单库上依次跑两组。若要并行运行，先准备两个不同的空库，确保 8199 和 8200 可用（可用 `E2E_PORT` 改起始端口），再运行

```sh
DATABASE_URL=postgres://mtable:mtable@127.0.0.1:55432/mtable_ci_test \
MT_E2E_EXTENDED_DATABASE_URL=postgres://mtable:mtable@127.0.0.1:55432/mtable_extended_test \
MT_E2E_EXTENDED=1 bash scripts/ci-e2e.sh
```

要额外验证日报生成和下载，在能以当前用户运行 Chromium 沙箱的环境加上 `MT_E2E_DAILY_PDF=1`。

## 在线演示

[公开演示](https://fhawktuo.github.io/mtable/)是独立的浏览器示例。只使用虚构数据，不连接应用后端。运行 `node --test scripts/demo.test.mjs` 验证交互，在项目根目录执行 `python3 -m http.server 5199 --bind 127.0.0.1 --directory demo` 即可本地体验。真实应用界面请用 `pnpm --dir web dev:mock`。

[Pages 工作流](.github/workflows/demo.yml)只从主分支部署演示文件，不打版本标签。请保持目录独立，勿加入真实记录、外部请求或追踪脚本。

## 依赖更新

[Dependabot](.github/dependabot.yml) 每周一检查 Cargo、前端依赖和 GitHub Actions。同一生态的小版本、补丁更新分组提交，主版本单独审查。安全更新单独分组。请核对兼容性、锁文件和许可变更后再合并。

本仓库的 Dependabot PR 会在打包前生成声明。如果内容变化，`web` 任务会提示并上传 `notices-patch`，不会写入 PR。合入前请在对应 PR 的最新提交上运行以下命令，或下载并解压该次运行的补丁，用 `git apply --check notices.patch && git apply notices.patch` 应用它。检查并随依赖变更提交 `THIRD_PARTY_NOTICES.txt`。缺少许可正文或需要修改 NOTICE 时仍须人工核对，普通 PR、主分支和版本标签都严格检查仓库文件。

```sh
bash scripts/refresh-notices.sh
git diff -- THIRD_PARTY_NOTICES.txt
```

## 维护第三方声明

第三方组件保留各自的版权和许可。当前清单覆盖 Linux x86_64 默认构建的服务端依赖（含构建依赖）、前端生产依赖，以及生成样式和运行时代码的 Tailwind CSS、Vite 和 Rolldown。更换编译目标、功能开关或基础镜像时，需按实际产物复核。镜像内的 Debian 软件包（包括可选的 Chromium 和字体）可查阅 `/usr/share/doc/<包名>/copyright`。

升级依赖后，在仓库根目录运行以下命令。检查新增组件的许可和子组件声明，将适用的上游署名同步到 [NOTICE](NOTICE)。

```sh
cargo fetch --locked --target x86_64-unknown-linux-gnu
pnpm --dir web install --frozen-lockfile
node scripts/third-party-notices.mjs
node scripts/third-party-notices.mjs --check
```

源码包和独立二进制发布包应随附 `LICENSE`、`NOTICE` 和 `THIRD_PARTY_NOTICES.txt`。前端构建会把三份文件复制到 `web/dist/licenses/`，发行镜像还在 `/usr/share/doc/mtable/` 保留一份。部署后可访问 `/licenses/LICENSE.txt`、`/licenses/NOTICE.txt` 和 `/licenses/THIRD_PARTY_NOTICES.txt`。
