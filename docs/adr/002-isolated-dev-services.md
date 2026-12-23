# ADR-002: Dịch vụ phát triển chạy riêng, không cần Docker

- **Trạng thái:** Chấp nhận
- **Ngày:** 2026-12-23
- **Sửa plan:** mục 12 dự định dùng PostgreSQL và NATS đang chạy sẵn trong WSL.

## Bối cảnh

PostgreSQL (5432) và NATS (4222) trong WSL là của việc khác. Máy dùng chung với 5 phiên làm việc nữa, WSL có 12 GB RAM, dự án được dùng khoảng 2 GB.

## Quyết định

- `scripts/services.sh` chạy PostgreSQL 19 + pgvector 1.0, NATS 2.15.4, Temporal 1.33 và versitygw (S3) từ file nhị phân trong `~/build/agent-os/tools`, chỉ nghe ở 127.0.0.1, cổng 26000-26999. Cả bốn dùng khoảng 320 MB khi rảnh.
- Script chỉ dừng tiến trình do chính nó tạo (theo file pid).
- `deploy/compose/dev.yml` có cùng dịch vụ và cùng cổng, cho máy muốn dùng Docker.
- `scripts/env.sh` đặt `CARGO_HOME`, `CARGO_TARGET_DIR` và `TMPDIR` vào `~/build/agent-os`, để không ghi vào cache chung.
- PostgreSQL không chạy bằng root, nên khi chạy bằng root script dùng user namespace.
