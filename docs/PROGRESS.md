# Tiến độ

Mọi số đo dưới đây lấy trên máy phát triển (8 nhân, WSL 12 GB) **trong lúc 5 phiên làm việc khác đang chạy**, nên thời gian chỉ có giá trị tham khảo. Lệnh chạy trong WSL, tại thư mục dự án.

## Việc cần bạn

- **Push lên GitHub.** Một phiên Claude khác báo bạn đã đồng ý push lên repo public `ai-agent-operating-system`. Chỉ thị bạn gõ trực tiếp ở phiên này là không push, nên code mới chỉ commit cục bộ. Hãy xác nhận trực tiếp nếu muốn push.

## Phase 0: Kiểm chứng (xong)

**Tiêu chí:** có ADR chọn Temporal hoặc phương án thay thế. **Đạt:** [ADR-001](adr/001-temporal.md) chọn Temporal.

| Việc | Kết quả | Chạy lại |
|---|---|---|
| P0.1 Workspace, CI, dịch vụ | PostgreSQL, NATS, Temporal, S3 riêng ở cổng 26xxx, khoảng 320 MB RAM | `bash scripts/services.sh start` |
| P0.2 Spike Temporal | 200/200 bước sau 20 lần `kill -9`, 10 lần trúng activity đang chạy, 20/20 signal | `bash scripts/c.sh cargo run -p spike-temporal -- chaos` |
| P0.3 Spike A2A | Không crate nào chạy được cả hai chiều với SDK chính thức; tự viết ([ADR-003](adr/003-a2a.md)) | xem `spikes/a2a/official.py` |
| P0.4 LLM giả lập | Streaming, kịch bản, độ trễ, 429, 529, ngắt giữa chừng, hóa đơn; từ chối lịch sử bị sửa như API thật | `bash scripts/c.sh cargo test -p ao-testkit` |

**Chưa kiểm chứng:**

- CI trên GitHub chưa chạy lần nào, vì chưa push.
- `deploy/compose/dev.yml` chưa chạy thử.
- Giới hạn 51.200 sự kiện một lịch sử của Temporal lấy theo tài liệu, chưa tự đo.

**Ghi ngoài phạm vi cho phép:** ở đầu Phase 0, một lệnh `cargo fetch` đã tải crate vào cache chung `~/.cargo/registry` trong WSL. Không có gì bị ghi đè hay xóa. Từ sau đó dự án dùng `CARGO_HOME` riêng.
