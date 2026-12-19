# Accept のパラメータ名検証不足によるヘッダー注入を修正する

- Created: 2026-12-18
- Completed: 2026-12-19
- Branch: feature/fix-accept-parameter-name-validation
- Polished: 2026-12-18

## 目的

`Accept::parse` がメディアレンジのパラメータ名を token として検証していないため、`Accept::parse` → `Display` の経路で CR/LF を含むヘッダー値を生成できてしまう。ヘッダー注入 (CWE-113) を防ぐ。

## 現状

`src/accept.rs` の `parse_media_range_item` では、パラメータ名を次のように取り出している。

- `let name = trim_ows(name).to_ascii_lowercase();`
- `q` 以外のパラメータについて、空チェックも token 検証もせず `params` に格納する
- `MediaRange` の `Display` 実装は `parameters` の名前をエスケープせずに `; {name}={value}` または `; {name}="{value}"` として出力する

そのため、公開 `parse` に CR/LF を含む入力文字列を渡すと、次のようにヘッダーを注入できる。

- 入力: `text/html; a\r\nX-Injected: 1=2`
- 出力: `text/html; a\r\nx-injected: 1=2`

HTTP デコーダ経由のヘッダー値は CR/LF を拒否しているが、`Accept::parse` は任意の `&str` を受け取る公開 API である。また DQUOTE や HTAB は実際のヘッダー値にも含まれ得るため、引用符構造を壊す入力も成立する。

## 設計方針

- `parse_media_range_item` で、`q` を含むすべてのパラメータ名に `is_valid_token` と非空チェックを適用する
- 不正なパラメータ名は `AcceptError::InvalidParameter` として拒否する
- `q` の重複拒否と QValue の既存の検証は維持する

## 完了条件

- `Accept::parse` が CR/LF、DQUOTE、HTAB、空文字列を含むパラメータ名を拒否する
- `Accept::parse("text/html; a\r\nX-Injected: 1=2")` が `AcceptError::InvalidParameter` を返す
- 有効なパラメータ名を含む入力から生成した `Display` 出力に改行が含まれない
- 有効なパラメータ名 (`charset`, `q`, `x-custom`) は従来どおり受理される
- CR/LF、DQUOTE、HTAB、空文字列、正常系の単体テストが追加されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する

## 解決方法

- `src/accept.rs` の `parse_media_range_item` で、`=` より前のパラメータ名を `trim_ows` した後に `is_valid_token` で検証し、空文字列や tchar 以外を含む名前を `AcceptError::InvalidParameter` で拒否するようにした
- パラメータ名は小文字化前に検証し、`q` を含むすべてのパラメータ名を対象にした。`q` の重複拒否と `QValue` の既存の検証は維持した
- `tests/test_accept.rs` に CR/LF、DQUOTE、HTAB、空文字列、CTL、非 tchar 文字、正常な token 名、`Display` 出力と再パースの単体テストを追加した
- `tests/helpers/quoted_string.rs` の CTL 検証用ヘルパーの doc をパラメータ名の検証にも使う実態に合わせた
- `CHANGES.md` の `## develop` に `[FIX]` エントリを追記した
