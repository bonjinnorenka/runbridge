# マルチクラウド S3 example (実験的)

S3 互換ストレージを読み書きする同じハンドラーを、Lambda / Cloud Run / CGI / Cloudflare Workers で動かすサンプルです。AWS SDK やバインディングではなく SigV4 + `reqwest` を使うため、`src/s3.rs` に環境ごとの分岐はありません。

> [!WARNING]
> 認証のないサンプルです。このまま公開すると、誰でもバケットを読み書きできます。公開する前に認証 middleware を追加してください。

| ルート | 内容 |
|---|---|
| `GET /objects/{key}` | オブジェクトを取得 |
| `PUT /objects/{key}` | リクエスト body を保存 |
| `GET /presign/{get\|put}/{key}` | 有効期限 5 分の署名付き URL を発行 |

## 設定

| 変数 | S3 | R2 |
|---|---|---|
| `S3_ENDPOINT` | `https://s3.<region>.amazonaws.com` | `https://<account_id>.r2.cloudflarestorage.com` |
| `S3_REGION` | `ap-northeast-1` など | `auto` |
| `S3_BUCKET` | バケット名 | バケット名 |
| `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` | IAM のキー | R2 API トークンのキー |
| `AWS_SESSION_TOKEN` | 一時認証情報の場合のみ | 不要 |

Lambda では実行ロールの認証情報が `AWS_*` に自動で入ります。Workers には相当する仕組みがないため、対象バケットだけに権限を絞ったキーを secret に登録します。

## 実行

```bash
# Cloud Run (Lambda / CGI は feature 名を変える)
cargo run --features cloud_run
```

```bash
# Cloudflare Workers (キーは .dev.vars に書く)
rustup target add wasm32-unknown-unknown
cargo install worker-build --version 0.9.0 --locked
npx wrangler@4 dev
```

```bash
# 起動したサーバーを検証する (バケットに smoke- で始まるファイルを書き込む)
node verify/smoke.mjs http://127.0.0.1:8080 http://127.0.0.1:8787
```

`Content-Encoding: gzip` / `br` 付きで保存されたオブジェクトは、どの環境でも `GET /objects/{key}` では展開済みの内容を返します(Workers の `fetch` が自動で展開するため、ネイティブ側を合わせています)。

大きいファイルは署名付き URL で直接やり取りしてください。RunBridge は body 全体をメモリに載せ、受信は既定で 5MB までです。
