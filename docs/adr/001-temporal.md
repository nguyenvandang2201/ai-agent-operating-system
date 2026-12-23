# ADR-001: Dùng Temporal (SDK Rust) cho độ bền, bọc sau trait

- **Trạng thái:** Chấp nhận
- **Ngày:** 2026-12-23
- **Bằng chứng:** `spikes/temporal`, chạy lại bằng `scripts/c.sh cargo run -p spike-temporal -- chaos` và `-- limits`

## Kết quả spike (P0.2)

`temporalio-sdk` 1.4.0, Temporal server 1.33.0 (`temporal server start-dev`, SQLite), kill bằng SIGKILL:

| Đo | Kết quả |
|---|---|
| Workflow 200 bước, kill worker 20 lần | 200/200 bước xong |
| Kill trúng lúc activity đang chạy | 10 lần, cả 10 bước được chạy lại |
| Kill trong lúc đang hồi phục từ lần trước | 10 lần |
| Signal gửi khi không có worker nào sống | nhận đủ 20/20, đúng thứ tự |
| Tạm dừng và chạy tiếp bằng signal | không bước nào chạy khi đang dừng |
| `continue-as-new` | 3 lần, trạng thái được giữ |
| Payload tối đa của một activity | 1,9 MB được nhận, 2,2 MB bị từ chối (giới hạn 2.097.152 byte) |

**Lần đo đầu bị loại.** Nó cũng báo "đạt" nhưng 0 bước bị chạy lại: các cú kill đều rơi vào lúc workflow đang đứng yên. Spike được sửa để kill đúng lúc activity đang chạy.

Giới hạn 51.200 sự kiện một lịch sử lấy theo plan, **chưa tự đo**. Thiết kế không dựa sát vào nó: run được `continue-as-new` sau mỗi 100 bước.

## Quyết định

Dùng Temporal. Không cần phương án event sourcing trên PostgreSQL.

## Điều rút ra cho thiết kế

- Sau khi worker chết, server vẫn giao workflow cho worker cũ đến hết `sticky_queue_schedule_to_start_timeout`, mặc định 10 giây. Đặt thấp hơn để hồi phục nhanh.
- Activity đang chạy chỉ được giao lại khi hết `start_to_close` hoặc `heartbeat_timeout`. Activity dài phải gửi heartbeat.
- Macro của SDK tạo module theo tên struct viết thường, nên workflow không thể tên là `Loop` hay `Match`.
- Logic vòng lặp agent nằm trong `ao-runtime` dưới dạng máy trạng thái thuần. `ao-temporal` chỉ dịch từng lệnh sang activity và signal, nên đổi nền độ bền không phải viết lại vòng lặp.
