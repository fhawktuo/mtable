# 多阶段：node 镜像里构建前端，rust 镜像里编译，运行镜像默认带 Chromium 和中文字体，纯快照部署可用 --build-arg MT_WITH_CHROMIUM=0。
#
# 用独立的依赖层兼容不支持 BuildKit 缓存挂载的构建器。
# 先只拷清单，用空壳源码把全部第三方依赖编译一次；之后只改业务代码时这一层命中缓存，不必重编依赖。
#
#   docker build --build-arg MT_GIT_HASH=$(git rev-parse --short=12 HEAD) -t mtable:dev .


FROM node:24-alpine AS web
WORKDIR /web
# 1) 前端依赖层。需要其他公共镜像源时传 --build-arg NPM_CONFIG_REGISTRY=...
ARG NPM_CONFIG_REGISTRY
RUN npm install -g pnpm@10.31.0
COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
# 2) 前端产物层：tsc 类型检查 + vite build → /web/dist
COPY web/ ./
COPY LICENSE NOTICE THIRD_PARTY_NOTICES.txt /
RUN pnpm build

FROM rust:1.97-slim-bookworm AS build
WORKDIR /app

# 1) 依赖层：清单不变则永远命中缓存
COPY Cargo.toml Cargo.lock ./
COPY .cargo/config.toml .cargo/config.toml
COPY crates/mt-core/Cargo.toml   crates/mt-core/Cargo.toml
COPY crates/mt-db/Cargo.toml     crates/mt-db/Cargo.toml
COPY crates/mt-db/sqlx/         crates/mt-db/sqlx/
COPY crates/mt-auth/Cargo.toml   crates/mt-auth/Cargo.toml
COPY crates/mt-storage/Cargo.toml crates/mt-storage/Cargo.toml
COPY crates/mt-flow/Cargo.toml   crates/mt-flow/Cargo.toml
COPY crates/mt-notify/Cargo.toml crates/mt-notify/Cargo.toml
COPY crates/mt-api/Cargo.toml    crates/mt-api/Cargo.toml
COPY crates/mt-worker/Cargo.toml crates/mt-worker/Cargo.toml
COPY crates/mt-server/Cargo.toml crates/mt-server/Cargo.toml
RUN for c in mt-core mt-db mt-auth mt-storage mt-api mt-flow mt-notify mt-worker; do \
      mkdir -p crates/$c/src && echo '' > crates/$c/src/lib.rs; \
    done \
 && mkdir -p crates/mt-server/src \
 && echo 'fn main() {}' > crates/mt-server/src/main.rs \
 && echo 'fn main() {}' > crates/mt-server/build.rs \
 && cargo build --locked --release -p mt-server

# 镜像里没有数据库：sqlx 宏全部读仓库里的 .sqlx 离线缓存（改了 SQL 要在本地重新生成并提交）
ENV SQLX_OFFLINE=true

# 2) 源码层：COPY 保留文件原始 mtime，可能早于上一步的产物，所以 touch 一下强制重编工作区 crate（依赖不动）
#    MT_GIT_HASH 放在这一层而不是上一层：它每次提交都会变，放上面会让依赖层缓存全部失效。
ARG MT_GIT_HASH=unknown
ENV MT_GIT_HASH=${MT_GIT_HASH}
COPY . .
RUN touch crates/*/src/lib.rs crates/mt-api/build.rs crates/mt-server/src/main.rs crates/mt-server/build.rs \
 && cargo build --locked --release -p mt-server \
 && cp target/release/mt-server /usr/local/bin/mtable

FROM debian:bookworm-slim AS run
ARG MT_WITH_CHROMIUM=1
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates $(if [ "$MT_WITH_CHROMIUM" = 1 ]; then echo chromium chromium-sandbox fonts-noto-cjk; fi) \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home /app mtable \
 && mkdir -p /data/storage /app \
 && chown -R mtable:mtable /data /app
COPY --from=build /usr/local/bin/mtable /usr/local/bin/mtable
USER mtable
# 工作目录固定成 /app：MT_STORAGE_DIR 的默认值 data/storage 是相对路径，没有 WORKDIR 时 cwd 是 /，
# 非 root 写不进去 → 所有上传 / 导入 / 导出回 STORAGE_UNAVAILABLE（2026-12-13 线上踩过）。
WORKDIR /app
COPY --from=web /web/dist /usr/local/mtable/web
ENV MT_BIND=0.0.0.0:8080 RUST_LOG=info,sqlx=warn MT_WEB_DIR=/usr/local/mtable/web MT_STORAGE_DIR=/data/storage
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 CMD ["/usr/local/bin/mtable", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/mtable"]
