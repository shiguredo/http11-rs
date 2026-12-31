//! server と proxy で共有するタイムアウト付き I/O ヘルパー

use std::time::Duration;

use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

/// 大きなデータを書き込むときに分割する単位
///
/// `write_timeout` は 1 回の `write_all` に適用するため、データ全体を 1 回で
/// 書くと総時間上限になってしまう。この単位で分割し、書き込みが進み続ける
/// 限り総時間が制限されないようにする。
const WRITE_CHUNK_SIZE: usize = 64 * 1024;

/// 現在時刻に `timeout` を加算した期限を返す
///
/// `checked_add` が失敗する極端な値では期限を設けない (`None`)。
pub(crate) fn deadline_after(timeout: Duration) -> Option<Instant> {
    Instant::now().checked_add(timeout)
}

/// `write_timeout` 付きで `write_all` する
///
/// データが `WRITE_CHUNK_SIZE` より大きい場合は分割し、それぞれの書き込みに
/// `timeout` を適用する。
pub(crate) async fn write_all_with_timeout<W>(
    writer: &mut W,
    data: &[u8],
    timeout: Duration,
) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    for chunk in data.chunks(WRITE_CHUNK_SIZE) {
        match tokio::time::timeout(timeout, writer.write_all(chunk)).await {
            Ok(result) => result?,
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "write timed out",
                ));
            }
        }
    }
    Ok(())
}

/// `write_timeout` 付きで `flush` する
pub(crate) async fn flush_with_timeout<W>(writer: &mut W, timeout: Duration) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    match tokio::time::timeout(timeout, writer.flush()).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "write timed out",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use tokio::io::AsyncReadExt;

    /// 単体テストの外側のタイムアウト (ハングを失敗にする)
    const OUTER_TIMEOUT: Duration = Duration::from_secs(5);

    /// 期限を計算できない極端な値では期限を設けない
    #[test]
    fn test_deadline_after_returns_none_for_duration_max() {
        assert!(
            deadline_after(Duration::MAX).is_none(),
            "checked_add が失敗する値では期限を設けないはず (実装バグ)"
        );
    }

    /// 書き込みが進み続ける場合は 1 回のタイムアウトより長い時間でも完了する
    #[tokio::test(flavor = "current_thread")]
    async fn test_write_all_with_timeout_allows_progress_beyond_timeout() {
        // バッファ容量を分割単位と同じにして、2 分割目以降は相手が読み切らないと
        // 書き切れない状態を作る。
        let (mut writer, mut reader) = tokio::io::duplex(WRITE_CHUNK_SIZE);
        let chunk_count = 16;
        let data = vec![b'x'; WRITE_CHUNK_SIZE * chunk_count];
        let expected_len = data.len();

        // 8 KiB を読むたびに 10 ms 待つ。1 分割 (64 KiB) に約 80 ms、2 分割目
        // 以降で約 1.2 秒かかるため、1 回の write_all なら 600 ms のタイムアウトを
        // 超えるが、分割すれば 1 分割あたり 80 ms で完了する。
        let reader_task = tokio::spawn(async move {
            let mut buf = [0u8; 8192];
            let mut total = 0usize;
            while total < expected_len {
                let n = reader
                    .read(&mut buf)
                    .await
                    .expect("duplex の読み取りは成功するはず (実装バグ)");
                if n == 0 {
                    break;
                }
                total += n;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            total
        });

        write_all_with_timeout(&mut writer, &data, Duration::from_millis(600))
            .await
            .expect("書き込みが進み続ける限りタイムアウトしないはず (実装バグ)");

        let total = reader_task
            .await
            .expect("読み取りタスクの終了は成功するはず (実装バグ)");
        assert_eq!(
            total, expected_len,
            "すべてのデータが書き込まれるはず (実装バグ)"
        );
    }

    /// 書き込みが詰まると write_all_with_timeout はタイムアウトする
    #[tokio::test(flavor = "current_thread")]
    async fn test_write_all_with_timeout_returns_error_when_stalled() {
        // 読み手を置かず、バッファ容量を分割単位より小さくして詰まらせる。
        let (mut writer, _reader) = tokio::io::duplex(1024);
        let data = vec![b'x'; WRITE_CHUNK_SIZE];

        let error = tokio::time::timeout(
            OUTER_TIMEOUT,
            write_all_with_timeout(&mut writer, &data, Duration::from_millis(50)),
        )
        .await
        .expect("タイムアウトの検証がハングした (実装バグ)")
        .expect_err("書き込みが詰まる場合はタイムアウトするはず (実装バグ)");
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::TimedOut,
            "タイムアウトのエラー種別が異なる (実装バグ)"
        );
    }

    /// flush が詰まると flush_with_timeout はタイムアウトする
    #[tokio::test(flavor = "current_thread")]
    async fn test_flush_with_timeout_returns_error_when_stalled() {
        // BufWriter にデータを溜め、容量より小さい duplex へ flush して詰まらせる。
        let (writer, _reader) = tokio::io::duplex(1024);
        let mut writer = tokio::io::BufWriter::with_capacity(4096, writer);
        writer
            .write_all(&vec![b'x'; 2000])
            .await
            .expect("BufWriter への書き込みは成功するはず (実装バグ)");

        let error = tokio::time::timeout(
            OUTER_TIMEOUT,
            flush_with_timeout(&mut writer, Duration::from_millis(50)),
        )
        .await
        .expect("タイムアウトの検証がハングした (実装バグ)")
        .expect_err("flush が詰まる場合はタイムアウトするはず (実装バグ)");
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::TimedOut,
            "タイムアウトのエラー種別が異なる (実装バグ)"
        );
    }
}
