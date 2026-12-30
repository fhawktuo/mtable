# mtable 前端

React 19 + TypeScript + Vite + antd 6（仅控件）+ Tailwind 4 + Zustand（仅 UI 状态）+ @tanstack/react-virtual。
表格本体自研（`src/features/grid`），颜色只来自 `src/theme/tokens.css` 的 `--mt-*` 变量。

## 运行

```bash
cd web
pnpm install --frozen-lockfile
pnpm dev                # 本机 cargo run 的后端，默认 http://127.0.0.1:8080
MT_API_TARGET=http://127.0.0.1:8180 pnpm dev  # 改用 Compose 应用
pnpm dev:mock           # 没有后端时：MT_MOCK=1 启用 web/mock 的内存版接口 + 演示数据
pnpm build              # tsc --noEmit + vite build → web/dist（后端托管，非 /api 路径回退 index.html）
pnpm lint               # check-hex：src 下禁止出现裸色值
pnpm test               # vitest（键盘导航 / 虚拟滚动 / 单元格编辑器）
```

依赖安装沿用本机的 registry。若需临时使用其他公共镜像源，先把 `REGISTRY_URL` 设为不含凭据的地址，再运行 `npm_config_registry="$REGISTRY_URL" pnpm install --frozen-lockfile`。个人 `.npmrc` 不随仓库分发。

截图自检需要本机安装 google-chrome。先用 `pnpm dev:mock --port 5199 --strictPort` 启动预览，再运行
`node scripts/screenshots.mjs http://localhost:5199`，输出到 `/tmp/mt-web-shots`（可用 `MT_SHOTS_DIR` 改）。

## 目录

- `src/api/` 接口合同类型（types.ts）、fetch 封装（client.ts，错误体 → ApiError）、按资源分的端点
- `src/theme/` tokens.css（设计令牌）、palette.ts（22 个调色板键 → CSS 变量）、antdTheme.ts（与令牌同值的 antd 主题）
- `src/shared/` 字段元信息、格式化、筛选算子白名单 / 求值、排序求值、时区工具（mock 也复用）
- `src/store/ui.ts` 选中单元格、编辑态、字段抽屉开关
- `src/app/` 路由（History 路由）、useResource
- `src/features/bases` 工作台；`features/table` 应用壳（Rail / 侧栏 / 视图条 / 工具栏 / 状态栏 / 新建表 / 新建记录）；
  `features/grid` 网格（表头拖拽、虚拟滚动、单元格与编辑器、冲突弹窗）；`features/field` 字段抽屉；`features/filter` 字段 / 筛选 / 排序下拉
- `mock/` Vite 中间件版内存接口（仅 MT_MOCK=1 时加载，不进生产构建）
- `scripts/check-hex.mjs` 色值检查；`scripts/screenshots.mjs` 无依赖 CDP 截图
