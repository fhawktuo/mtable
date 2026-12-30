//! 文件放哪（合同 docs/API-M5.md §0.5、§3.4）：一个 trait [Storage] + 本地目录的实现 [LocalDir]。
//!
//! 库里只存元数据，二进制永远在这儿（技术方案 D14）。接口和 worker 都只跟 trait 打交道，
//! 以后换对象存储只加一个实现。
//!
//! 键是相对路径：files/ab/cd/<文件 id>、imports/<任务 id>/source、exports/<任务 id>.csv。
//! 键都由程序拼出来、不接用户输入；[check_key] 再兜一道底：只认小写字母、数字与斜杠、减号、点，
//! 不许空段、点、两个点。
//!
//! 方法返回装进盒子的 Future（不用原生 async fn）：这样 trait 能当 `dyn Storage` 用，
//! 接口和 worker 拿一份 `Arc<dyn Storage>` 就行，不用把实现类型带得到处都是。

use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use arc_swap::ArcSwap;
use bytes::Bytes;
use mt_core::{
    error::{AppError, ErrorCode},
    settings::{StorageBackend, StorageSettings},
};
use tokio::io::{AsyncRead, AsyncWrite};

mod s3;
pub use s3::S3Storage;
mod anchors;
pub use anchors::{AnchorStore, ArchiveObject, ArchiveReceipt, PutOutcome, check_external};

pub type BoxReader = Box<dyn AsyncRead + Unpin + Send>;
pub type BoxWriter = Box<dyn AsyncWrite + Unpin + Send>;
/// 装进盒子的 Future：trait 对象的方法只能这么返回。
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 存储里的一个对象（[Storage::list]）：键是相对路径，size 是字节数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageEntry {
    pub key: String,
    pub size: u64,
}

/// 文件存储。不存在与「存取失败」是两回事：前者是 None，后者是 Err（STORAGE_UNAVAILABLE）。
pub trait Storage: Send + Sync {
    /// 整个写进去（小文件：导入的源文件、缩略图）。
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> BoxFut<'a, Result<(), AppError>>;

    /// 整个读出来；不存在 = None。
    fn get<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<Bytes>, AppError>>;

    /// 按流读（下载、回给浏览器）；不存在 = None。
    fn open<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<BoxReader>, AppError>>;

    /// 新建（已存在就覆盖）一个文件、按流写；父目录不存在就建。
    /// 写完必须 flush 再 shutdown，否则最后一段可能还在缓冲里。
    fn create<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<BoxWriter, AppError>>;

    /// 删掉；本来就不存在也算成功。
    fn delete<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<(), AppError>>;

    /// 文件字节数；不存在 = None。
    fn size<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<u64>, AppError>>;

    /// 全部对象，按键排序（存储迁移 / 清理用，合同 API-M9 §2.4）。键只认 [check_key] 过得去的，
    /// 别的（本地目录里随手放的、前缀外的）当不存在。
    fn list(&self) -> BoxFut<'_, Result<Vec<StorageEntry>, AppError>>;

    /// 给启动日志 / 页面看的一句话（后端 + 位置，不含密钥）。
    fn describe(&self) -> String {
        "storage".to_string()
    }
}

/// 键合法性：非空、不以 / 开头、只含小写字母数字与 / - .、没有空段和 . / ..。
pub fn check_key(key: &str) -> Result<(), AppError> {
    let shape = !key.is_empty()
        && !key.starts_with('/')
        && key.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'/' | b'-' | b'.')
        });
    let ok = shape
        && key
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..");
    if ok {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::InternalError,
            format!("存储键不合法：{key:?}"),
        ))
    }
}

/// 文件读写出错 → STORAGE_UNAVAILABLE（可重试）。往文件存储里写导出结果的调用方也用它。
pub fn storage_error(e: io::Error) -> AppError {
    AppError::new(ErrorCode::StorageUnavailable, "文件存储不可用")
        .with_source(e)
        .retryable()
}

/// 文件存储的运行时句柄（合同 API-M9 §4）：后端可以在页面上切换，调用点每次取当前实例。
/// 切换时 [StorageHandle::swap] 换掉整份；正在用旧实例写的那次上传照旧写完。
#[derive(Clone)]
pub struct StorageHandle(Arc<ArcSwap<Arc<dyn Storage>>>);

impl StorageHandle {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self(Arc::new(ArcSwap::from_pointee(storage)))
    }

    /// 当前实例（Arc 克隆，便宜；拿着它做完一次读写，中途不会变）。
    pub fn current(&self) -> Arc<dyn Storage> {
        // arc-swap 只装 Sized 的，所以里面多套一层 Arc；这里把里层那份拿出来
        (*self.0.load_full()).clone()
    }

    /// 换成另一个后端。
    pub fn swap(&self, storage: Arc<dyn Storage>) {
        self.0.store(Arc::new(storage));
    }
}

/// 按设置建一个存储实例（合同 API-M9 §4.2）。这里不探连通性：S3 暂时连不上不算配错，
/// 真正读写时才报 STORAGE_UNAVAILABLE；格式不对才是 CONFIG_INVALID。
pub fn from_settings(s: &StorageSettings) -> Result<Arc<dyn Storage>, AppError> {
    match s.backend {
        StorageBackend::Local => {
            let dir = s.local_dir.trim();
            if dir.is_empty() {
                return Err(config_invalid("storage.localDir", "本地目录不能为空"));
            }
            Ok(Arc::new(LocalDir::new(dir)))
        }
        StorageBackend::S3 => s3::from_settings(&s.s3),
    }
}

fn config_invalid(path: &str, reason: &str) -> AppError {
    AppError::new(ErrorCode::ConfigInvalid, reason)
        .with_details(serde_json::json!({ "path": path }))
}

/// 本地目录。目录不用预先存在：第一次写的时候建。读的时候目录不在 = 文件不存在。
#[derive(Debug, Clone)]
pub struct LocalDir {
    root: PathBuf,
}

impl LocalDir {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 存储根目录（启动日志里打一行，部署的人好确认文件落在哪）。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// MT_STORAGE_DIR；没设或为空 = 工作目录下的 data/storage。
    pub fn from_env() -> Result<Self, AppError> {
        let root = match std::env::var("MT_STORAGE_DIR") {
            Err(_) => PathBuf::from("data/storage"),
            Ok(raw) if raw.trim().is_empty() => PathBuf::from("data/storage"),
            Ok(raw) => PathBuf::from(raw.trim()),
        };
        Ok(Self::new(root))
    }

    fn path(&self, key: &str) -> Result<PathBuf, AppError> {
        check_key(key)?;
        Ok(self.root.join(key))
    }

    /// 文件不存在 → None；别的错误照常报。
    async fn optional<T>(r: impl Future<Output = io::Result<T>>) -> Result<Option<T>, AppError> {
        match r.await {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(storage_error(e)),
        }
    }
}

impl Storage for LocalDir {
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> BoxFut<'a, Result<(), AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            if let Some(dir) = path.parent() {
                tokio::fs::create_dir_all(dir)
                    .await
                    .map_err(storage_error)?;
            }
            tokio::fs::write(&path, &bytes).await.map_err(storage_error)
        })
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<Bytes>, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            Ok(LocalDir::optional(tokio::fs::read(&path))
                .await?
                .map(Bytes::from))
        })
    }

    fn open<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<BoxReader>, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            Ok(LocalDir::optional(tokio::fs::File::open(&path))
                .await?
                .map(|f| Box::new(f) as BoxReader))
        })
    }

    fn create<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<BoxWriter, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            let dir = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(storage_error)?;
            let file = tokio::fs::File::create(&path)
                .await
                .map_err(storage_error)?;
            Ok(Box::new(tokio::io::BufWriter::with_capacity(256 * 1024, file)) as BoxWriter)
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<(), AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            match tokio::fs::remove_file(&path).await {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(storage_error(e)),
                _ => Ok(()),
            }
        })
    }

    fn describe(&self) -> String {
        format!("local:{}", self.root.display())
    }

    fn size<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<u64>, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            let meta = LocalDir::optional(tokio::fs::metadata(&path)).await?;
            Ok(meta.map(|m| m.len()))
        })
    }

    fn list(&self) -> BoxFut<'_, Result<Vec<StorageEntry>, AppError>> {
        Box::pin(async move {
            let mut out = Vec::new();
            if tokio::fs::metadata(&self.root).await.is_ok() {
                walk(&self.root, &self.root, &mut out).await?;
            }
            out.sort_by(|a, b| a.key.cmp(&b.key));
            Ok(out)
        })
    }
}

/// 递归读目录：文件的相对路径（/ 分隔）就是键。
fn walk<'a>(
    dir: &'a Path,
    root: &'a Path,
    out: &'a mut Vec<StorageEntry>,
) -> BoxFut<'a, Result<(), AppError>> {
    Box::pin(async move {
        let io = |e: io::Error| storage_error(e);
        let mut rd = tokio::fs::read_dir(dir).await.map_err(io)?;
        while let Some(entry) = rd.next_entry().await.map_err(io)? {
            let path = entry.path();
            let kind = entry.file_type().await.map_err(io)?;
            if kind.is_dir() {
                walk(&path, root, out).await?;
            } else if kind.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                let key = rel.to_string_lossy().replace('\\', "/");
                if check_key(&key).is_ok() {
                    out.push(StorageEntry {
                        key,
                        size: entry.metadata().await.map_err(io)?.len(),
                    });
                }
            }
        }
        Ok(())
    })
}

/// 试一下这个存储能不能用（页面上「测试连接」，合同 API-M9 §2.3）：写一个探针对象、读回来比对、删掉，
/// 再确认删干净了。任何一步出错都原样返回（STORAGE_UNAVAILABLE 带原因）。
/// 探针键不带用户输入：`probe-<uuid>`（平铺，不在本地目录里留下空目录）。
pub async fn probe(storage: &dyn Storage) -> Result<(), AppError> {
    let key = format!("probe-{}", uuid::Uuid::now_v7());
    let payload = Bytes::from_static(b"mtable storage probe");
    storage.put(&key, payload.clone()).await?;
    let read = storage.get(&key).await?;
    if read.as_ref() != Some(&payload) {
        let _ = storage.delete(&key).await;
        return Err(AppError::new(
            ErrorCode::StorageUnavailable,
            "写进去再读回来内容不一致",
        ));
    }
    storage.delete(&key).await?;
    if storage.size(&key).await?.is_some() {
        return Err(AppError::new(
            ErrorCode::StorageUnavailable,
            "删除后对象仍然存在",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn tmp(tag: &str) -> LocalDir {
        LocalDir::new(std::env::temp_dir().join(format!(
            "mt-storage-{tag}-{}-{}",
            std::process::id(),
            mt_core::new_id()
        )))
    }

    #[tokio::test]
    async fn put_get_open_create_delete() {
        let s = tmp("roundtrip");
        assert_eq!(s.get("files/ab/cd/x").await.unwrap(), None);
        assert!(s.open("files/ab/cd/x").await.unwrap().is_none());
        assert_eq!(s.size("files/ab/cd/x").await.unwrap(), None);
        s.delete("files/ab/cd/x").await.unwrap();

        s.put("files/ab/cd/x", Bytes::from_static(b"hello"))
            .await
            .unwrap();
        assert_eq!(
            s.get("files/ab/cd/x").await.unwrap().unwrap(),
            &b"hello"[..]
        );
        assert_eq!(s.size("files/ab/cd/x").await.unwrap(), Some(5));
        let mut r = s.open("files/ab/cd/x").await.unwrap().unwrap();
        let mut buf = Vec::new();
        r.read_to_end(&mut buf).await.unwrap();
        assert_eq!(buf, b"hello");

        // 覆盖写
        s.put("files/ab/cd/x", Bytes::from_static(b"hi"))
            .await
            .unwrap();
        assert_eq!(s.size("files/ab/cd/x").await.unwrap(), Some(2));

        // 按流写：建目录、flush + shutdown 之后才完整
        let mut w = s.create("exports/j1.csv").await.unwrap();
        w.write_all(b"a,b\r\n").await.unwrap();
        w.write_all(&[0xEF, 0xBB, 0xBF]).await.unwrap();
        w.flush().await.unwrap();
        w.shutdown().await.unwrap();
        assert_eq!(s.get("exports/j1.csv").await.unwrap().unwrap().len(), 8);

        s.delete("exports/j1.csv").await.unwrap();
        assert_eq!(s.get("exports/j1.csv").await.unwrap(), None);

        // 当 trait 对象用
        let d: std::sync::Arc<dyn Storage> = std::sync::Arc::new(s);
        assert_eq!(d.size("files/ab/cd/x").await.unwrap(), Some(2));
    }

    #[test]
    fn keys_are_locked_down() {
        for ok in ["files/ab/cd/0193-id", "imports/j1/source", "exports/j1.csv"] {
            check_key(ok).unwrap();
        }
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "a//b",
            "a/./b",
            "A/B",
            "a b",
            "a\\b",
            "a/b/",
            "a\u{4E2D}b",
        ] {
            assert!(check_key(bad).is_err(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn list_walks_nested_dirs_and_skips_odd_names() {
        let s = tmp("list");
        // 根目录还不存在 = 空
        assert_eq!(s.list().await.unwrap(), Vec::<StorageEntry>::new());
        s.put("files/ab/cd/x", Bytes::from_static(b"hello"))
            .await
            .unwrap();
        s.put("exports/j1.csv", Bytes::from_static(b"a,b"))
            .await
            .unwrap();
        s.put("imports/i1/source", Bytes::from_static(b"x"))
            .await
            .unwrap();
        std::fs::write(s.root().join("README.md"), "随手放的").unwrap();
        std::fs::write(s.root().join("files/Bad Name.txt"), "大写加空格").unwrap();
        let got = s.list().await.unwrap();
        assert_eq!(
            got,
            vec![
                StorageEntry {
                    key: "exports/j1.csv".into(),
                    size: 3
                },
                StorageEntry {
                    key: "files/ab/cd/x".into(),
                    size: 5
                },
                StorageEntry {
                    key: "imports/i1/source".into(),
                    size: 1
                },
            ]
        );
    }
}
