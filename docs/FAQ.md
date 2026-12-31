# 常见问题与排查

以下命令默认在保存了 `compose.yml` 和 `.env` 的安装目录中执行。文件仍叫 `compose.release.yml` 时，在 `docker compose` 后加 `-f compose.release.yml`。请先确认项目名，避免误操作其他实例。

### 只想试用，必须启动数据库吗？

[在线示例](https://fhawktuo.github.io/mtable/)只演示任务编辑、视图切换、筛选和统计，编辑只保存在页面内存里。刷新或切换语言会重置。要体验完整界面，可在源码目录运行 `pnpm --dir web dev:mock`，首次运行前按 [README](../README.md#本地开发) 安装依赖。真实协作和持久化需要后端与数据库。

### 为什么远程服务器的 8180 端口打不开？

独立安装文件默认仅监听宿主机回环地址。可在自己的电脑上执行 `ssh -N -L 8180:127.0.0.1:8180 user@example.org`，把主机和用户名换成自己的。保持连接，浏览器打开 [本机 8180](http://127.0.0.1:8180)。先完成首位管理员设置，再考虑反向代理和 HTTPS。

### 应用没启动，先看什么？

```sh
docker compose ps -a
docker compose logs --tail=80 db app
curl -fsS http://127.0.0.1:8180/readyz
```

- 数据库显示不健康时，检查启动日志、剩余磁盘和卷权限。`POSTGRES_PASSWORD` 仅在创建新数据库时初始化密码，直接改 `.env` 不会同步现有数据库密码。
- 数据库已就绪但应用连接失败时，检查应用和数据库是否使用同一密码。示例把密码放入连接 URL，建议使用生成的随机十六进制串。
- 端口冲突时，独立镜像配置使用 `MT_PORT=8182`，源码配置使用 `MT_HTTP_PORT=127.0.0.1:8182`。保存后重新执行 `docker compose up -d --wait`，按选定端口访问。

### 镜像拉取失败或架构不匹配？

运行 `docker compose config --images` 核对镜像名和标签，再执行 `docker compose pull app`。独立配置的 `MT_VERSION` 填写 [已发布的标签](https://github.com/fhawktuo/mtable/releases)，包含小写 `v`。公开镜像支持 Linux amd64、arm64，普通主分支提交不会生成新标签。

### 更换文件后看不到旧数据？

先停止新实例的写入，检查 `docker compose ls` 和 `docker volume ls`。独立配置默认使用项目名 `mtable-release`，已有源码安装的项目名可能不同。确认原有数据库、附件卷和项目名后再操作。不要用 `down -v` 排查。

### 页面正常但日报 PDF 失败？

容器内执行 `docker compose exec app mtable check-report`，单文件部署执行 `./mtable check-report`。检查 Chromium、中文字体、运行用户和浏览器沙箱支持。详见[部署说明](部署.md#日报推送与后台任务升级)。

### 如何提交反馈？

使用[问题模板](https://github.com/fhawktuo/mtable/issues/new?template=bug.yml)，附版本、架构、安装方式、脱敏日志和最短复现步骤。不要贴出 `.env`、完整的 Compose 展开结果、真实数据或访问凭据。涉及安全和隐私时使用[私密反馈](../SECURITY.md)。
