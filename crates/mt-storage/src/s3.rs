//! S3 兼容对象存储（合同 docs/API-M9.md §4、技术方案 D14）：[S3Storage] 把 [Storage] 的键映射成对象键，
//! 走 object_store 的 AWS 协议实现（MinIO、阿里云 OSS、AWS S3、R2 都认这一套）。
//!
//! 按流写（[Storage::create]）是 [S3Writer]：攒够一个分片就开 multipart、传一片；内存里最多一个分片 + 一小块。
//! 没攒够就 shutdown 的小文件走单次 PutObject。没 shutdown 就被丢掉（上传出错）→ Drop 里发 AbortMultipart，
//! 不给 bucket 留半截的分片。
//!
//! 不存在（NoSuchKey / 404）= None；别的错 = STORAGE_UNAVAILABLE（可重试），和本地目录一个口径。

use std::{
    future::Future,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};

use bytes::{Bytes, BytesMut};
use mt_core::{
    error::{AppError, ErrorCode},
    settings::{MAX_PART_MB, MIN_PART_MB, S3Settings},
};
use object_store::{
    ClientOptions, MultipartUpload, ObjectStore, ObjectStoreExt, PutPayload, UploadPart,
    aws::{AmazonS3, AmazonS3Builder},
    path::Path,
};
use tokio::io::AsyncWrite;
use tokio_util::io::StreamReader;

use crate::{BoxFut, BoxReader, BoxWriter, Storage, StorageEntry, check_key, storage_error};

type BoxFutStatic<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// 对象存储的错 → 我们的错。不存在调用方当 None；其余都是「存储不可用」（带原始错误）。
fn object_error(e: object_store::Error) -> AppError {
    match &e {
        object_store::Error::NotFound { path, .. } => {
            AppError::new(ErrorCode::StorageUnavailable, format!("对象不存在：{path}"))
        }
        object_store::Error::InvalidPath { source } => {
            AppError::new(ErrorCode::InternalError, format!("对象键不合法：{source}"))
        }
        _ => storage_error(e.into()),
    }
}

/// 不存在 → None，其它照常报。
fn optional<T>(r: Result<T, object_store::Error>) -> Result<Option<T>, AppError> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e @ object_store::Error::NotFound { .. }) => {
            let _ = e;
            Ok(None)
        }
        Err(e) => Err(object_error(e)),
    }
}

/// 装 ring 的 TLS / 签名 provider（reqwest 那边没绑 provider，得有人装一次；装过了就算了）。
/// ring 不含后量子算法，对 S3 来说无所谓（和 webhook、LDAP 一套）。
#[allow(deprecated)]
pub(crate) fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// 按设置建 S3 实例（合同 API-M9 §4.2）。格式不对 → CONFIG_INVALID（details.path 指到字段）；
/// 这里不探连通性，连不上在真正读写时报 STORAGE_UNAVAILABLE。
pub fn from_settings(s: &S3Settings) -> Result<Arc<dyn Storage>, AppError> {
    let bucket = s.bucket.trim();
    if bucket.is_empty() {
        return Err(config_invalid("storage.s3.bucket", "用 S3 就得填 bucket"));
    }
    let key_id = s.access_key_id.trim();
    if key_id.is_empty() {
        return Err(config_invalid(
            "storage.s3.accessKeyId",
            "用 S3 就得填 Access Key ID",
        ));
    }
    let secret = s.secret_access_key.trim();
    if secret.is_empty() {
        return Err(config_invalid(
            "storage.s3.secretAccessKey",
            "用 S3 就得填 Secret Access Key",
        ));
    }
    let endpoint = s.endpoint.trim().trim_end_matches('/');
    if endpoint.starts_with("http://") && !s.allow_http {
        return Err(config_invalid(
            "storage.s3.endpoint",
            "http 端点得把 allowHttp 打开",
        ));
    }
    install_crypto_provider();
    let region = s.region.trim();
    let mut builder = AmazonS3Builder::new()
        .with_bucket_name(bucket)
        .with_region(region)
        .with_access_key_id(key_id)
        .with_secret_access_key(secret)
        .with_allow_http(s.allow_http)
        .with_virtual_hosted_style_request(!s.path_style);
    if !endpoint.is_empty() {
        builder = builder.with_endpoint(endpoint);
    }
    let token = s.session_token.trim();
    if !token.is_empty() {
        builder = builder.with_token(token);
    }
    if s.skip_tls_verify {
        builder =
            builder.with_client_options(ClientOptions::new().with_allow_invalid_certificates(true));
    }
    let store: Arc<AmazonS3> = match builder.build() {
        Ok(s3) => Arc::new(s3),
        Err(e) => {
            return Err(config_invalid(
                "storage.s3.endpoint",
                format!("S3 配置不对：{e}"),
            ));
        }
    };
    let prefix = s.prefix.trim().trim_matches('/').to_string();
    let target = describe_target(endpoint, bucket, region, &prefix);
    Ok(Arc::new(S3Storage::new(
        store,
        target,
        prefix,
        part_size_bytes(s.part_mb),
    )))
}

/// 给日志 / 页面看的一句：s3://host/bucket/prefix，不含密钥。
pub(crate) fn describe_target(endpoint: &str, bucket: &str, region: &str, prefix: &str) -> String {
    let host = if endpoint.is_empty() {
        format!("s3.{region}.amazonaws.com")
    } else {
        endpoint
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .to_string()
    };
    if prefix.is_empty() {
        format!("s3://{host}/{bucket}")
    } else {
        format!("s3://{host}/{bucket}/{prefix}")
    }
}

fn part_size_bytes(part_mb: i64) -> usize {
    part_mb.clamp(MIN_PART_MB, MAX_PART_MB) as usize * 1024 * 1024
}

pub(crate) fn config_invalid(path: &str, reason: impl std::fmt::Display) -> AppError {
    AppError::new(ErrorCode::ConfigInvalid, reason.to_string())
        .with_details(serde_json::json!({ "path": path }))
}

/// S3 兼容存储：{prefix}{key} 就是对象键。只依赖 object_store 的 [ObjectStore]，测试里换成内存实现。
pub struct S3Storage {
    store: Arc<dyn ObjectStore>,
    target: String,
    prefix: String,
    part_size: usize,
}

impl std::fmt::Debug for S3Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Storage")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl S3Storage {
    /// 从已经建好的 object_store 实例包一层（[from_settings] 是给页面设置用的入口）。
    pub fn new(
        store: Arc<dyn ObjectStore>,
        target: String,
        prefix: String,
        part_size: usize,
    ) -> Self {
        Self {
            store,
            target,
            prefix,
            part_size: part_size.max(MIN_PART_MB as usize * 1024 * 1024),
        }
    }

    /// 日志 / 页面看的一句：s3://host/bucket/prefix，不含密钥。
    pub fn target(&self) -> &str {
        &self.target
    }

    fn path(&self, key: &str) -> Result<Path, AppError> {
        check_key(key)?;
        Path::parse(format!("{}{}", self.prefix, key)).map_err(|e| {
            AppError::new(ErrorCode::InternalError, format!("对象键不合法：{e}")).with_source(e)
        })
    }
}

impl Storage for S3Storage {
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> BoxFut<'a, Result<(), AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            self.store
                .put(&path, PutPayload::from_bytes(bytes))
                .await
                .map(|_| ())
                .map_err(object_error)
        })
    }

    fn get<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<Bytes>, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            match optional(self.store.get(&path).await)? {
                None => Ok(None),
                Some(result) => result.bytes().await.map(Some).map_err(object_error),
            }
        })
    }

    fn open<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<BoxReader>, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            Ok(optional(self.store.get(&path).await)?.map(|result| {
                // object_store 的错能直接变 io::Error，StreamReader 边读边转
                Box::new(StreamReader::new(result.into_stream())) as BoxReader
            }))
        })
    }

    fn create<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<BoxWriter, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            Ok(Box::new(S3Writer::new(Arc::clone(&self.store), path, self.part_size)) as BoxWriter)
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<(), AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            // S3 删不存在的 key 本来就是 200
            self.store.delete(&path).await.map_err(object_error)
        })
    }

    fn size<'a>(&'a self, key: &'a str) -> BoxFut<'a, Result<Option<u64>, AppError>> {
        Box::pin(async move {
            let path = self.path(key)?;
            Ok(optional(self.store.head(&path).await)?.map(|m| m.size))
        })
    }

    fn list(&self) -> BoxFut<'_, Result<Vec<StorageEntry>, AppError>> {
        Box::pin(async move {
            use tokio_stream::StreamExt;
            let prefix = if self.prefix.is_empty() {
                None
            } else {
                Some(Path::parse(&self.prefix).map_err(|e| {
                    AppError::new(ErrorCode::InternalError, format!("对象前缀不合法：{e}"))
                        .with_source(e)
                })?)
            };
            let mut out = Vec::new();
            let mut stream = self.store.list(prefix.as_ref());
            while let Some(item) = stream.next().await {
                let meta = item.map_err(object_error)?;
                let raw = meta.location.as_ref();
                let key = raw.strip_prefix(&self.prefix).unwrap_or(raw);
                if check_key(key).is_ok() {
                    out.push(StorageEntry {
                        key: key.to_string(),
                        size: meta.size,
                    });
                }
            }
            out.sort_by(|a, b| a.key.cmp(&b.key));
            Ok(out)
        })
    }

    fn describe(&self) -> String {
        self.target.clone()
    }
}

/// 分片上传进行到哪了。
enum Stage {
    /// 还没够一片：全部攒在 buffer 里
    Buffer,
    /// 第一片够了，正在开 multipart 会话
    Starting(BoxFutStatic<object_store::Result<Box<dyn MultipartUpload>>>),
    /// 会话开着，最多一片在传
    Uploading {
        upload: Option<Box<dyn MultipartUpload>>,
        inflight: Option<UploadPart>,
    },
    /// 单次 PutObject 或 CompleteMultipart 在跑
    Finishing(BoxFutStatic<object_store::Result<()>>),
    Done,
    /// 出错了，不再收数据
    Failed,
}

/// 按流写的 S3 写入器（见模块说明）。
pub struct S3Writer {
    store: Arc<dyn ObjectStore>,
    path: Path,
    part_size: usize,
    buffer: BytesMut,
    stage: Stage,
}

impl S3Writer {
    pub fn new(store: Arc<dyn ObjectStore>, path: Path, part_size: usize) -> Self {
        let part_size = part_size.max(MIN_PART_MB as usize * 1024 * 1024);
        Self {
            store,
            path,
            part_size,
            buffer: BytesMut::with_capacity(part_size),
            stage: Stage::Buffer,
        }
    }

    /// 结束状态下的写：Done / Failed / 收尾中都不再收数据；不是结束状态回 Pending（借用 ended 的调用方只看 Ready）。
    fn ended(&self) -> Poll<io::Result<()>> {
        match self.stage {
            Stage::Done => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "S3 上传已经结束",
            ))),
            Stage::Failed => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "S3 上传已经出错",
            ))),
            Stage::Finishing(_) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "S3 上传正在收尾",
            ))),
            _ => Poll::Pending,
        }
    }

    /// 出错了：会话要是开着，后台作废掉（别留半截分片），然后进 Failed。
    fn fail(&mut self) {
        if let Stage::Uploading {
            upload: Some(mut upload),
            ..
        } = std::mem::replace(&mut self.stage, Stage::Failed)
        {
            spawn_abort(&mut upload);
        }
    }

    /// 开会话：Buffer → Starting → Uploading。
    fn start(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.stage {
            Stage::Buffer => {
                let store = Arc::clone(&self.store);
                let path = self.path.clone();
                self.stage =
                    Stage::Starting(Box::pin(async move { store.put_multipart(&path).await }));
            }
            Stage::Starting(f) => match f.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => {
                    self.fail();
                    return Poll::Ready(Err(e.into()));
                }
                Poll::Ready(Ok(upload)) => {
                    self.stage = Stage::Uploading {
                        upload: Some(upload),
                        inflight: None,
                    };
                }
            },
            _ => {}
        }
        Poll::Ready(Ok(()))
    }

    /// 把传中的那片（或收尾的 future）等到结束；没有就立刻 Ready。
    fn settle(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Stage::Finishing(f) = &mut self.stage {
            return match f.as_mut().poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(Err(e)) => {
                    self.fail();
                    Poll::Ready(Err(e.into()))
                }
                Poll::Ready(Ok(())) => {
                    self.stage = Stage::Done;
                    Poll::Ready(Ok(()))
                }
            };
        }
        let Stage::Uploading { inflight, .. } = &mut self.stage else {
            return Poll::Ready(Ok(()));
        };
        if let Some(f) = inflight.as_mut() {
            match f.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => {
                    self.fail();
                    return Poll::Ready(Err(e.into()));
                }
                Poll::Ready(Ok(())) => {}
            }
        }
        *inflight = None;
        Poll::Ready(Ok(()))
    }

    /// 够一片就发一片：先等上一片发完，再从 buffer 切 part_size 出去。没开会话就先开。
    fn pump(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.buffer.len() >= self.part_size {
            if let Poll::Ready(r) = self.ended() {
                return Poll::Ready(r);
            }
            // 开会话（第一轮只是发起，后面几轮等它回来）
            while matches!(self.stage, Stage::Buffer | Stage::Starting(_)) {
                ready!(self.start(cx))?;
            }
            ready!(self.settle(cx))?;
            let Stage::Uploading { upload, inflight } = &mut self.stage else {
                unreachable!("start 之后一定是 Uploading");
            };
            let upload = upload.as_mut().expect("会话开着");
            let part = self.buffer.split_to(self.part_size).freeze();
            *inflight = Some(upload.put_part(PutPayload::from_bytes(part)));
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for S3Writer {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if let Poll::Ready(Err(e)) = this.ended() {
            return Poll::Ready(Err(e));
        }
        // 缓冲满了先腾：上一片发完 / 会话开好才算有空间。腾不出来就 Pending，一个字节都不收：
        // 收了再报 Pending，调用方下次会把同一段再写一遍。
        if this.buffer.len() >= this.part_size {
            ready!(this.pump(cx))?;
        }
        // 一次最多收满一个分片的量，发出去再收下一批：内存有上限
        let room = this.part_size - this.buffer.len();
        let n = buf.len().min(room);
        this.buffer.extend_from_slice(&buf[..n]);
        // 攒够一片就顺手发；这一轮发不动也没关系，数据已经收下了，按收下的量报 Ready
        match this.pump(cx) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            _ => Poll::Ready(Ok(n)),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if matches!(this.stage, Stage::Done) {
            return Poll::Ready(Ok(()));
        }
        if let Poll::Ready(r) = this.ended() {
            return Poll::Ready(r);
        }
        // 会话还开着 / 片还没发出去的，先推进到「都在传」，再等传中的那片
        ready!(this.pump(cx))?;
        this.settle(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        match &this.stage {
            Stage::Done => return Poll::Ready(Ok(())),
            Stage::Failed => {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "S3 上传已经出错",
                )));
            }
            _ => {}
        }
        // 正在开会的 / 传片的，先等到一个稳定点
        match &this.stage {
            Stage::Starting(_) => {
                ready!(this.start(cx))?;
                ready!(this.settle(cx))?;
            }
            Stage::Uploading { .. } => ready!(this.settle(cx))?,
            _ => {}
        }
        match &mut this.stage {
            Stage::Uploading { upload, .. } => {
                let mut upload = upload.take().expect("会话开着");
                let part = std::mem::take(&mut this.buffer).freeze();
                this.stage = Stage::Finishing(Box::pin(async move {
                    // 最后一片 + Complete；任何一步失败都把会话作废，不留半截分片
                    let result = match if part.is_empty() {
                        Ok(())
                    } else {
                        upload.put_part(PutPayload::from_bytes(part)).await
                    } {
                        Err(e) => Err(e),
                        Ok(()) => upload.complete().await.map(|_| ()),
                    };
                    if result.is_err() {
                        let _ = upload.abort().await;
                    }
                    result
                }));
            }
            Stage::Buffer => {
                let payload = PutPayload::from_bytes(std::mem::take(&mut this.buffer).freeze());
                let store = Arc::clone(&this.store);
                let path = this.path.clone();
                this.stage = Stage::Finishing(Box::pin(async move {
                    store.put(&path, payload).await.map(|_| ())
                }));
            }
            _ => {}
        }
        // 等收尾结束；这一轮没完下一轮 poll_shutdown 再进 settle
        this.settle(cx)
    }
}

/// 会话没收尾就不要了：后台发 AbortMultipart（不在 tokio 运行时里就只能算了）。
fn spawn_abort(upload: &mut Box<dyn MultipartUpload>) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let mut upload = std::mem::replace(upload, Box::new(NoUpload));
        handle.spawn(async move {
            let _ = upload.abort().await;
        });
    }
}

impl Drop for S3Writer {
    fn drop(&mut self) {
        // 没 shutdown（调用方出错把 writer 丢了）：后台把会话作废，别留半截分片
        self.fail();
    }
}

/// 占位：会话已经交给后台作废去了，原位置放它。
#[derive(Debug)]
struct NoUpload;

#[async_trait::async_trait]
impl MultipartUpload for NoUpload {
    fn put_part(&mut self, _data: PutPayload) -> UploadPart {
        Box::pin(async {
            Err(object_store::Error::NotSupported {
                source: "none".into(),
            })
        })
    }
    async fn complete(&mut self) -> object_store::Result<object_store::PutResult> {
        Err(object_store::Error::NotSupported {
            source: "none".into(),
        })
    }
    async fn abort(&mut self) -> object_store::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream::BoxStream;
    use object_store::memory::InMemory;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const PART: usize = 5 * 1024 * 1024;

    fn memory_storage(prefix: &str) -> (S3Storage, Arc<InMemory>) {
        let store = Arc::new(InMemory::new());
        let target = format!("s3://memory/bucket/{prefix}");
        (
            S3Storage::new(store.clone(), target, prefix.to_string(), PART),
            store,
        )
    }

    async fn read_all(mut r: BoxReader) -> Vec<u8> {
        let mut buf = Vec::new();
        r.read_to_end(&mut buf).await.unwrap();
        buf
    }

    #[tokio::test]
    async fn same_contract_as_local_dir() {
        let (s, store) = memory_storage("mt/");
        // 不存在 = None；删不存在的也算成功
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
        assert_eq!(
            read_all(s.open("files/ab/cd/x").await.unwrap().unwrap()).await,
            b"hello"
        );
        // 对象键 = prefix + key
        store
            .head(&Path::parse("mt/files/ab/cd/x").unwrap())
            .await
            .unwrap();
        // 覆盖写
        s.put("files/ab/cd/x", Bytes::from_static(b"hi"))
            .await
            .unwrap();
        assert_eq!(s.size("files/ab/cd/x").await.unwrap(), Some(2));

        // 非法键
        assert!(s.get("../x").await.is_err());
        assert!(s.get("/etc/passwd").await.is_err());

        // 小文件按流写：shutdown 之后才完整
        let mut w = s.create("exports/j1.csv").await.unwrap();
        w.write_all(b"a,b\r\n").await.unwrap();
        w.write_all(&[0xEF, 0xBB, 0xBF]).await.unwrap();
        w.flush().await.unwrap();
        w.shutdown().await.unwrap();
        assert_eq!(s.get("exports/j1.csv").await.unwrap().unwrap().len(), 8);
        // 结束以后再写 / 再 shutdown
        assert!(w.write(b"x").await.is_err());
        w.shutdown().await.unwrap();

        // 空文件
        let mut w = s.create("exports/empty.csv").await.unwrap();
        w.shutdown().await.unwrap();
        assert_eq!(s.size("exports/empty.csv").await.unwrap(), Some(0));

        s.delete("exports/j1.csv").await.unwrap();
        assert_eq!(s.get("exports/j1.csv").await.unwrap(), None);

        // 当 trait 对象用
        let d: Arc<dyn Storage> = Arc::new(S3Storage::new(store, "t".into(), "mt/".into(), PART));
        assert_eq!(d.size("files/ab/cd/x").await.unwrap(), Some(2));
        assert_eq!(d.describe(), "t");

        // 列表：只认前缀下、键合法的对象，去掉前缀、按键排序
        s.put("files/ab/cd/a", Bytes::from_static(b"1"))
            .await
            .unwrap();
        assert_eq!(
            d.list().await.unwrap(),
            vec![
                StorageEntry {
                    key: "exports/empty.csv".into(),
                    size: 0
                },
                StorageEntry {
                    key: "files/ab/cd/a".into(),
                    size: 1
                },
                StorageEntry {
                    key: "files/ab/cd/x".into(),
                    size: 2
                },
            ]
        );
    }

    #[tokio::test]
    async fn big_stream_goes_multipart_and_lands_whole() {
        let (s, store) = memory_storage("");
        let payload: Vec<u8> = (0..PART * 2 + 1234).map(|i| (i % 251) as u8).collect();
        let mut w = s.create("files/aa/bb/big").await.unwrap();
        for chunk in payload.chunks(64 * 1024) {
            w.write_all(chunk).await.unwrap();
        }
        // 传到一半对象还不该出现（没 complete）
        w.shutdown().await.unwrap();
        let got = s.get("files/aa/bb/big").await.unwrap().unwrap();
        assert_eq!(&got[..], &payload[..]);
        assert_eq!(
            s.size("files/aa/bb/big").await.unwrap(),
            Some(payload.len() as u64)
        );
        store
            .head(&Path::parse("files/aa/bb/big").unwrap())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dropped_upload_is_aborted() {
        let (s, _store) = memory_storage("");
        let mut w = s.create("files/aa/bb/gone").await.unwrap();
        w.write_all(&vec![7u8; PART + 1]).await.unwrap();
        drop(w);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(s.size("files/aa/bb/gone").await.unwrap(), None);
    }

    /// 每个写请求先慢一拍：模拟真 S3（开 multipart 会话要来回一趟，第一次 poll 一定 Pending）。
    /// InMemory 立刻就绪，测不出「先收数据再 Pending」这类问题。
    #[derive(Debug)]
    struct SlowStore(Arc<InMemory>);

    impl std::fmt::Display for SlowStore {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "SlowStore")
        }
    }

    #[async_trait::async_trait]
    impl ObjectStore for SlowStore {
        async fn put_opts(
            &self,
            location: &Path,
            payload: PutPayload,
            opts: object_store::PutOptions,
        ) -> object_store::Result<object_store::PutResult> {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            self.0.put_opts(location, payload, opts).await
        }

        async fn put_multipart_opts(
            &self,
            location: &Path,
            opts: object_store::PutMultipartOptions,
        ) -> object_store::Result<Box<dyn MultipartUpload>> {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            self.0.put_multipart_opts(location, opts).await
        }

        async fn get_opts(
            &self,
            location: &Path,
            options: object_store::GetOptions,
        ) -> object_store::Result<object_store::GetResult> {
            self.0.get_opts(location, options).await
        }

        async fn get_ranges(
            &self,
            location: &Path,
            ranges: &[std::ops::Range<u64>],
        ) -> object_store::Result<Vec<Bytes>> {
            self.0.get_ranges(location, ranges).await
        }

        fn delete_stream(
            &self,
            locations: BoxStream<'static, object_store::Result<Path>>,
        ) -> BoxStream<'static, object_store::Result<Path>> {
            self.0.delete_stream(locations)
        }

        fn list(
            &self,
            prefix: Option<&Path>,
        ) -> BoxStream<'static, object_store::Result<object_store::ObjectMeta>> {
            self.0.list(prefix)
        }

        fn list_with_offset(
            &self,
            prefix: Option<&Path>,
            offset: &Path,
        ) -> BoxStream<'static, object_store::Result<object_store::ObjectMeta>> {
            self.0.list_with_offset(prefix, offset)
        }

        async fn list_with_delimiter(
            &self,
            prefix: Option<&Path>,
        ) -> object_store::Result<object_store::ListResult> {
            self.0.list_with_delimiter(prefix).await
        }

        async fn copy_opts(
            &self,
            from: &Path,
            to: &Path,
            options: object_store::CopyOptions,
        ) -> object_store::Result<()> {
            self.0.copy_opts(from, to, options).await
        }

        async fn rename_opts(
            &self,
            from: &Path,
            to: &Path,
            options: object_store::RenameOptions,
        ) -> object_store::Result<()> {
            self.0.rename_opts(from, to, options).await
        }
    }

    #[tokio::test]
    async fn slow_backend_keeps_every_byte_once() {
        // 真 S3 开会话要来回一趟，第一次 poll 是 Pending。曾经 poll_write 先收数据再 Pending：
        // 调用方下次把同一段再写一遍（重复），或者缓冲满了报 Ok(0)（WriteZero）。
        let store: Arc<dyn ObjectStore> = Arc::new(SlowStore(Arc::new(InMemory::new())));
        let s = S3Storage::new(store, "s3://memory/bucket".into(), String::new(), PART);
        let payload: Vec<u8> = (0..PART * 2 + 1234).map(|i| (i % 251) as u8).collect();
        let mut w = s.create("files/aa/bb/slow").await.unwrap();
        for chunk in payload.chunks(128 * 1024) {
            w.write_all(chunk).await.unwrap();
        }
        w.flush().await.unwrap();
        w.shutdown().await.unwrap();
        let got = s.get("files/aa/bb/slow").await.unwrap().unwrap();
        assert_eq!(&got[..], &payload[..]);
    }

    fn settings() -> S3Settings {
        S3Settings {
            endpoint: "http://127.0.0.1:9000".into(),
            bucket: "mtable".into(),
            access_key_id: "ak".into(),
            secret_access_key: "sk-secret-value".into(),
            allow_http: true,
            path_style: true,
            prefix: "/mt/".into(),
            part_mb: 8,
            ..Default::default()
        }
    }

    #[test]
    fn from_settings_builds_and_hides_secrets() {
        let s = from_settings(&settings()).unwrap();
        let d = s.describe();
        assert_eq!(d, "s3://127.0.0.1:9000/mtable/mt");
        assert!(!d.contains("sk-secret-value"));
    }

    fn rejected(s: &S3Settings) -> AppError {
        let Err(e) = from_settings(s) else {
            panic!("应该被拒绝")
        };
        e
    }

    #[test]
    fn from_settings_rejects_bad_config() {
        let mut s = settings();
        s.bucket.clear();
        let e = rejected(&s);
        assert_eq!(e.code, ErrorCode::ConfigInvalid);
        assert_eq!(e.details.unwrap()["path"], "storage.s3.bucket");
        let mut s = settings();
        s.secret_access_key.clear();
        let e = rejected(&s);
        assert_eq!(e.details.unwrap()["path"], "storage.s3.secretAccessKey");
        // http 端点没开 allow_http → object_store 建不出来
        let mut s = settings();
        s.allow_http = false;
        let e = rejected(&s);
        assert_eq!(e.code, ErrorCode::ConfigInvalid);
        assert_eq!(e.details.unwrap()["path"], "storage.s3.endpoint");
    }
}
