# Content-Disposition のパラメータ名検証不足によるヘッダー注入を修正する

- Created: 2026-12-18
- Completed: {YYYY-MM-DD}
- Branch: feature/fix-content-disposition-parameter-name-validation
- Polished: 2026-12-18

## 目的

`ContentDisposition::parse` がパラメータ名を token として検証していないため、`ContentDisposition::parse` → `Display` の経路で CR/LF を含むヘッダー値を生成できてしまう。ヘッダー注入 (CWE-113) を防ぐ。

## 現状

`src/content_disposition.rs` の `ContentDisposition::parse` では、パラメータ名を次のように取り出している。

- `let param_name = trim_ows(&part[..eq_pos]).to_ascii_lowercase();`
- 空チェックも token 検証もせず、未知のパラメータは `cd.parameters` にそのまま格納する
- `Display` 実装は `cd.parameters` の名前をエスケープせずに `; {name}="{value}"` として出力する

そのため、公開 `parse` に CR/LF を含む入力文字列を渡すと、次のようにヘッダーを注入できる。

- 入力: `attachment; a\r\nX-Injected: 1=2`
- 出力: `attachment; a\r\nx-injected: 1="2"`

HTTP デコーダ経由のヘッダー値は CR/LF を拒否しているが、`ContentDisposition::parse` は任意の `&str` を受け取る公開 API である。また DQUOTE や HTAB は実際のヘッダー値にも含まれ得るため、引用符構造を壊す入力も成立する。

## 設計方針

- `ContentDisposition::parse` で、既知・未知を問わずすべてのパラメータ名に `is_valid_token` と非空チェックを適用する
- 不正なパラメータ名は `ContentDispositionError::InvalidParameter` として拒否する
- `filename` / `filename*` / `name` の既存の取り扱いと、有効な token の後方互換性は維持する

## 完了条件

- `ContentDisposition::parse` が CR/LF、DQUOTE、HTAB、空文字列を含むパラメータ名を拒否する
- `ContentDisposition::parse("attachment; a\r\nX-Injected: 1=2")` が `ContentDispositionError::InvalidParameter` を返す
- 有効なパラメータ名を含む入力から生成した `Display` 出力に改行が含まれない
- 有効なパラメータ名 (`filename`, `filename*`, `name`, `x-custom`) は従来どおり受理される
- CR/LF、DQUOTE、HTAB、空文字列、正常系の単体テストが追加されている
- `make fmt && make clippy && make check && make test` がすべて成功する
- `CHANGES.md` の `## develop` に `[FIX]` を追記する
