# sqlx 离线缓存

query! / query_as! 宏在编译期连数据库校验 SQL。这里的 JSON 是每条语句的校验结果（列名、类型、可空性）。

- 本地开发：不需要手动维护。仓库根的 .cargo/config.toml 设了 SQLX_OFFLINE_DIR，只要连着开发库编译
  （DATABASE_URL 在 .env 里），宏就会把结果自动写回这个目录。改了 SQL 之后重新编译即可。
  必须在仓库根目录运行 cargo（路径是相对的）。
- 镜像构建：没有数据库，Dockerfile 用 SQLX_OFFLINE=true 读这份缓存，所以 .sqlx/ 必须随代码一起提交。
- 手工重建（比如换了机器没有开发库）：需要 sqlx-cli 时用 cargo sqlx prepare；本机没装也能靠上面第一条自动生成。

文件名是 SQL 文本的哈希，改一个字符就是一个新文件；旧文件在确认没人用之后可以删。
