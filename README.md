# rust-proxy

高性能正向代理，域名/IP 白名单网络沙盒。

## 原理

```
Bot (Rust)  ──127.0.0.1:8888──→  rust-proxy  ──白名单──→  外网
              iptables 限制                      检查域名/IP
              只能连 localhost                   通过→转发, 拒绝→403
```

Bot 进程被 OS 防火墙限制只能连接 localhost，所有外网流量必须经过 proxy。
Proxy 检查每个连接的目标域名/IP，不在白名单的直接返回 403。

## 性能

- CONNECT 隧道（HTTPS/WSS）：建立后 `tokio::io::copy` 零拷贝双向转发，无解析开销
- 零第三方网络库：只用 tokio TCP，最小攻击面
- Release 二进制：1.7MB

## 使用

```bash
# 1. 编译
cargo build --release

# 2. 配置白名单
vim config.toml

# 3. 启动代理
./target/release/rust-proxy config.toml

# 4. 配置 bot 走代理
HTTP_PROXY=http://127.0.0.1:8888 HTTPS_PROXY=http://127.0.0.1:8888 ./bot

# 5. (可选) iptables 限制 bot 只能连 localhost
iptables -A OUTPUT -m owner --uid-owner bot -d 127.0.0.0/8 -j ACCEPT
iptables -A OUTPUT -m owner --uid-owner bot -j DROP
```

## 配置

```toml
listen = "127.0.0.1:8888"

[allow]
domains = [
    "gamma-api.polymarket.com",
    "ws-subscriptions-clob.polymarket.com",
    "data-api.polymarket.com",
    "stream.binance.com",
]

ips = [
    # "52.84.123.45",
]
```

域名匹配支持子域名：配置 `example.com` 自动允许 `foo.example.com`。
localhost / 127.0.0.1 / ::1 始终允许。
