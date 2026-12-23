# AI Agent Operating System: kế hoạch xây dựng

> Nền tảng chạy và quản lý hàng nghìn AI Agent cùng lúc: lập lịch, bộ nhớ, phân quyền công cụ, giao tiếp, kiểm soát chi phí, khôi phục tác vụ.
> Ngôn ngữ chính: Rust. Ngày viết: 2026-12-23. Phiên bản công nghệ ở mục 4 được tra ngày này.

## 1. Tóm tắt

**Kết luận: khả thi cao.** Agent dành phần lớn thời gian chờ LLM và công cụ trả lời, nên một máy 8 nhân giữ được hàng nghìn agent đồng thời bằng Tokio. Giới hạn thật là **chi phí token và giới hạn tốc độ của API**, không phải CPU.

RustPilot đã có sẵn nhiều phần: event stream, policy engine, kho secret, audit log, hàng đợi NATS JetStream, OpenTelemetry. Dự án này tổng quát hóa chúng từ "agent trình duyệt" thành "agent bất kỳ".

**Ba quyết định quan trọng nhất**

1. **Temporal lo độ bền, NATS lo truyền tin.** Temporal giữ trạng thái và chạy tiếp tác vụ sau sự cố. NATS chuyển sự kiện thời gian thực và tin nhắn giữa agent. Không dùng cả hai làm hàng đợi công việc.
2. **Mọi tác động ra ngoài đi qua một cổng duy nhất** (syscall gateway): gọi LLM, gọi tool, đọc bộ nhớ, nhắn agent khác. Phân quyền, chi phí, audit và giới hạn tốc độ nằm ở một chỗ, agent không có đường vòng.
3. **Ngân sách phải giữ chỗ trước khi gọi, không chỉ đếm sau.** Với hàng nghìn agent song song, đếm sau thì đã vượt ngân sách.

## 2. Phạm vi

Đối chiếu với hệ điều hành để thiết kế nhất quán:

| Hệ điều hành | Trong hệ thống này | Phase |
|---|---|---|
| Tiến trình | Agent run: trạng thái, cha/con, tín hiệu dừng | 1 |
| Bộ lập lịch | Xếp hàng theo ưu tiên, công bằng giữa tenant, giới hạn đồng thời | 3 |
| Bộ nhớ | Ngắn hạn (hội thoại), dài hạn (ghi nhớ), chia sẻ (bảng chung) | 2, 4 |
| Lời gọi hệ thống | Syscall gateway: LLM, tool, memory, message | 1 |
| Quyền | Capability gắn với từng run, chỉ thu hẹp khi giao cho agent con | 2 |
| IPC | Tin nhắn nội bộ qua NATS; agent bên ngoài qua A2A | 4 |
| Driver | MCP server | 2 |
| cgroup | Ngân sách tiền, token, thời gian, số tool | 1, 3 |
| Phục hồi sau sự cố | Temporal workflow | 1 |
| `top`, `ps`, `kill` | CLI `aosctl` và giao diện web | 1, 5 |

### Chỉ tiêu

| Chỉ tiêu | Ngưỡng |
|---|---|
| Agent đồng thời với LLM giả lập, trên máy bạn | ≥ 2.000 |
| Kill ngẫu nhiên worker | 100% run tiếp tục hoặc kết thúc với trạng thái rõ ràng |
| Vượt ngân sách | Không quá chi phí của các lệnh gọi đang bay |
| Tool có tác động ra ngoài chạy hai lần sau sự cố | 0, trên các tool hỗ trợ khóa chống lặp |
| Độ trễ lập lịch p99 khi còn chỗ trống | < 100 ms |

### Ngoài phạm vi

Tự huấn luyện model, trình tạo agent kéo thả (P-116 đã làm hướng này), chợ agent công khai.

## 3. Kiến trúc

```mermaid
flowchart TB
    U[aosctl / Web / API] --> API[API server - axum]
    EXT[Agent bên ngoài] <-->|A2A 1.0| API
    API --> T[Temporal]
    T --> W1[Agent worker 1]
    T --> W2[Agent worker N]
    W1 & W2 --> SG[Syscall gateway]
    SG --> POL[Policy + capability]
    SG --> BUD[Ngân sách]
    SG --> LLM[LLM router]
    SG --> TOOL[MCP host + sandbox]
    SG --> MEM[Memory service]
    SG --> MSG[NATS JetStream]
    LLM --> CL[Claude API / vLLM]
    BUD <--> PG[(PostgreSQL)]
    MEM <--> PG
    W1 & W2 -.->|transcript| OBJ[(Object store)]
    SG -.->|event, audit| MSG
    MSG -.-> API
```

### 3.1 Vòng đời một run

```mermaid
stateDiagram-v2
    [*] --> Queued
    Queued --> Running: có chỗ và còn ngân sách
    Running --> WaitingHuman: cần duyệt
    WaitingHuman --> Running: duyệt / từ chối
    Running --> WaitingMessage: chờ agent khác
    WaitingMessage --> Running
    Running --> Paused: người dùng hoặc hết quota
    Paused --> Queued
    Running --> Succeeded
    Running --> Failed
    Running --> Cancelled
```

### 3.2 Dùng Temporal đúng cách

- **Workflow** = vòng lặp agent, phải tất định. **Activity** = gọi LLM, gọi tool, ghi bộ nhớ.
- Lịch sử một workflow có giới hạn (khoảng 51.200 sự kiện hoặc 50 MB, mỗi payload khoảng 2 MB; kiểm tra lại ở Phase 0). Vì vậy transcript lưu ở object store, workflow chỉ giữ con trỏ và băm. Run dài dùng `continue-as-new`.
- Duyệt của con người, tạm dừng, hủy: dùng signal. Chờ nhiều ngày không tốn worker.
- Agent con = child workflow, nên hủy cha thì hủy con.

### 3.3 Chống chạy lặp

Temporal đảm bảo activity chạy **ít nhất một lần**. Nếu worker chết sau khi gửi email nhưng trước khi báo xong, activity sẽ chạy lại. Mỗi tool khai báo một loại:

| Loại | Xử lý khi không rõ đã chạy chưa |
|---|---|
| `read_only` | Chạy lại |
| `idempotent` | Chạy lại với cùng khóa `run_id/step/tool_call_id` |
| `side_effect` | Không tự chạy lại. Ghi ý định trước khi gọi; sau sự cố thì kiểm tra hoặc hỏi người |

### 3.4 Ngân sách

```text
giữ chỗ = token vào ước tính × giá vào + max_tokens × giá ra
nếu (đã dùng + đang giữ + giữ chỗ) > hạn mức  →  từ chối trước khi gọi
sau khi gọi: thay phần giữ chỗ bằng chi phí thật từ usage
```

Ngân sách có cây: tổ chức → dự án → run → run con. Giữ chỗ phải thành công ở mọi tầng, trong một giao dịch. Phần giữ chỗ có hạn, để worker chết không khóa tiền mãi.

## 4. Công nghệ

| Thành phần | Chọn | Ghi chú |
|---|---|---|
| Runtime | Rust, tokio 1.55, axum | |
| Độ bền | Temporal server 1.33, `temporalio-sdk` 1.4 | SDK Rust thông báo GA tháng 9/2026, còn mới. Bọc sau trait |
| Truyền tin | NATS 2.15, `async-nats` 0.53 | RustPilot đã dùng |
| Tool | MCP, `rmcp` 3.17, spec 2026-07-28 | Bản này bỏ phiên và bước bắt tay, server không giữ trạng thái |
| Agent với agent | A2A 1.0 | Thử `ra2a`, `a2a-rs` ở Phase 0; nếu chưa đủ tin cậy thì sinh code từ proto chính thức |
| LLM | Claude `claude-opus-5-6` qua SDK Rust `anthropic` 0.5 (beta); adapter vLLM | Mục 4.1 |
| Lưu trữ | PostgreSQL + pgvector, object store tương thích S3 | |
| Sandbox tool | Container giới hạn quyền; gVisor hoặc Firecracker sau | |
| Triển khai | Docker Compose, rồi Kubernetes | |

### 4.1 Lưu ý khi gọi Claude

- Giá `claude-opus-5-6`: 4 USD vào, 20 USD ra cho 1 triệu token; đọc cache 0,20 USD. Model này yêu cầu lưu dữ liệu 30 ngày.
- Lịch sử hội thoại **chỉ nối thêm**, không sửa phần cũ. Sửa sẽ làm hỏng thinking block và trả lỗi 400. Đây cũng là ADR-003 của RustPilot.
- Không gửi `temperature`, không ép `tool_choice`. Luôn xử lý `stop_reason` là `refusal`, và bật `fallbacks: "default"`.
- Danh sách tool và system prompt giữ nguyên thứ tự để tận dụng cache. Chỉ dẫn mới giữa chừng gửi bằng tin nhắn `role: "system"`.
- **Phương án thay thế:** Claude Managed Agents đã có sẵn vòng lặp agent và sandbox do Anthropic vận hành. Dự án này tự xây vì mục tiêu chính là xây tầng điều phối. Có thể thêm Managed Agents như một loại runtime sau.

### 4.2 Chi phí khi chạy nhiều agent

Ví dụ một run 20 bước, prompt trung bình 20.000 token, 90% đọc từ cache, mỗi bước sinh 800 token (bỏ qua phí ghi cache):

```text
vào mới : 20 × 2.000  × 4 USD/1M    = 0,16 USD
từ cache: 20 × 18.000 × 0,20 USD/1M = 0,07 USD
ra      : 20 × 800    × 20 USD/1M   = 0,32 USD
tổng ≈ 0,55 USD/run  →  1.000 run ≈ 550 USD
```

Vì vậy **test tải luôn dùng LLM giả lập**. Model thật chỉ dùng cho bộ đánh giá nhỏ, có trần chi phí.

## 5. Cấu trúc source code

```text
agent-os/
├── crates/
│   ├── ao-core/         # Run, Capability, Budget, Event; không I/O
│   ├── ao-kernel/       # syscall gateway: policy → ngân sách → thực thi → audit
│   ├── ao-runtime/      # vòng lặp agent, trait DurableRuntime
│   ├── ao-temporal/     # cài đặt DurableRuntime bằng Temporal
│   ├── ao-sched/        # ưu tiên, công bằng, giới hạn đồng thời
│   ├── ao-llm/          # Claude, vLLM, mock; giới hạn tốc độ chung
│   ├── ao-mcp/          # MCP host, danh mục tool, sandbox
│   ├── ao-memory/
│   ├── ao-bus/          # NATS
│   ├── ao-a2a/
│   ├── ao-store/
│   ├── ao-server/       # REST, WebSocket, đăng nhập
│   └── ao-testkit/      # LLM giả lập, tool giả lập, tiêm lỗi
├── bins/{aos-server,aos-worker,aosctl}/
├── web/
├── agents/              # định nghĩa agent mẫu (TOML + prompt)
├── deploy/{compose,helm}/
└── docs/{adr,runbooks,reports}/
```

Trước khi viết mới, xem lại `rp-policy`, `rp-store`, `rp-telemetry`, `rp-orchestrator`, `rp-memory` của RustPilot. Chép phần dùng được sang và tổng quát hóa. Chưa nên tách thư viện chung khi hai dự án còn thay đổi.

## 6. Giao diện lõi

```rust
pub enum Syscall {
    Llm(LlmRequest),
    Tool { name: ToolName, input: Value, call_id: CallId },
    MemoryRead(MemoryQuery),
    MemoryWrite(MemoryItem),
    Send { to: AgentAddr, body: Message },
    Spawn(SpawnRequest),
    AskHuman(ApprovalRequest),
}

#[async_trait]
pub trait Kernel: Send + Sync {
    async fn call(&self, ctx: &RunCtx, call: Syscall) -> Result<SyscallResult, SyscallError>;
}

pub struct Capability {
    pub tools: Vec<ToolGrant>,        // tên tool + ràng buộc tham số
    pub memory_scopes: Vec<Scope>,
    pub can_message: Vec<AgentPattern>,
    pub max_children: u32,
    pub budget: Budget,
    pub expires_at: OffsetDateTime,
}

impl Capability {
    /// Quyền của con luôn là tập con của cha. Property test bắt buộc.
    pub fn attenuate(&self, req: &Capability) -> Result<Capability, Denied>;
}
```

Định nghĩa agent là file có phiên bản:

```toml
[agent]
name = "researcher"
version = "1.2.0"
model = "claude-opus-5-6"
effort = "medium"
system_prompt = "prompts/researcher.md"

[capability]
tools = ["web.search", "web.fetch"]
max_children = 4

[budget]
usd = 1.0
max_steps = 40
wall_time = "20m"
```

## 7. Lộ trình

Cỡ việc: **S** = 1 PR, **M** = 2–4 PR, **L** = từ 5 PR. Không ghi số tuần: RustPilot dự tính 6–7 tháng nhưng từ plan tới v1.0 chỉ mất khoảng 3 ngày. Phase kết thúc theo tiêu chí.

### Phase 0: Kiểm chứng (M)

- P0.1 Workspace, CI, compose gồm PostgreSQL, NATS, Temporal.
- P0.2 Spike Temporal Rust: workflow 200 bước, kill worker 20 lần, dùng signal và `continue-as-new`.
- P0.3 Spike A2A: gọi qua lại với một agent mẫu chính thức.
- P0.4 LLM giả lập: kịch bản, độ trễ, lỗi 429, usage.
- **Xong khi:** ADR chọn Temporal, hoặc chuyển sang phương án event sourcing trên PostgreSQL nếu SDK chưa ổn.

### Phase 1: Một agent chạy bền (L)

- P1.1 `ao-core`, `ao-kernel` với LLM và tool nội bộ.
- P1.2 Vòng lặp agent dạng workflow, transcript ở object store.
- P1.3 Ngân sách có giữ chỗ.
- P1.4 `aosctl run|ps|logs|kill|resume`.
- **Xong khi:** kill worker ở mọi bước, run vẫn hoàn thành, tổng chi phí tính đúng.

### Phase 2: Tool và quyền (L)

- P2.1 MCP host cho stdio và HTTP, theo spec 2026-07-28.
- P2.2 Capability, thu hẹp quyền, policy theo tham số.
- P2.3 Ba loại tool và ghi ý định (mục 3.3).
- P2.4 Sandbox, chặn mạng nội bộ, kho secret.
- P2.5 Con người duyệt.
- P2.6 Tóm tắt khi hội thoại dài.
- **Xong khi:** bộ test tấn công không vượt được quyền; agent con không có quyền mà cha không có.

### Phase 3: Nhiều agent (L)

- P3.1 Bộ lập lịch: ưu tiên, công bằng giữa tenant, chống bỏ đói.
- P3.2 Giới hạn tốc độ LLM chung cho mọi worker; đọc header giới hạn và `retry-after`.
- P3.3 Tạm dừng, tiếp tục, dừng khẩn cấp toàn hệ thống.
- P3.4 Test tải 2.000 agent bằng LLM giả lập.
- **Xong khi:** đạt chỉ tiêu mục 2; một tenant không chiếm hết chỗ.

### Phase 4: Phối hợp và bộ nhớ (L)

- P4.1 Tin nhắn giữa agent, hộp thư bền, chống lặp.
- P4.2 Các mẫu phối hợp: chia việc rồi gộp, đường ống, người làm và người kiểm.
- P4.3 Bộ nhớ dài hạn: ghi, tìm, hết hạn, nguồn gốc của mỗi mục.
- P4.4 A2A: công bố agent của mình, gọi agent ngoài.
- P4.5 Phát hiện vòng lặp và bế tắc: giới hạn độ sâu cây, số tin qua lại.
- **Xong khi:** một bài nghiên cứu nhiều nguồn cho kết quả tốt hơn một agent đơn trên bộ đánh giá, tính cả chi phí.

### Phase 5: Production, v1.0 (L)

- P5.1 Web: cây run, dòng thời gian, chi phí, duyệt, dừng.
- P5.2 Helm, autoscale worker theo hàng đợi.
- P5.3 Replay một run từ lịch sử để gỡ lỗi mà không gọi model.
- P5.4 Triển khai phiên bản agent mới dần dần; run cũ giữ phiên bản cũ.
- P5.5 Chaos test, runbook, tài liệu.
- **Xong khi:** mất từng thành phần một, hệ thống xử lý đúng như runbook; tag v1.0.

## 8. Kiểm thử

- **Property test:** thu hẹp quyền, ngân sách không vượt, lập lịch không bỏ đói.
- **Replay test của Temporal:** lưu lịch sử mẫu, chạy lại với code mới để phát hiện thay đổi phá vỡ run đang chạy.
- **Tiêm lỗi:** kill worker, NATS mất kết nối, DB chậm, LLM trả 429 hoặc ngắt giữa stream.
- **Tấn công:** nội dung độc hại trong kết quả tool, tin nhắn từ agent khác, dữ liệu bộ nhớ.
- **Đánh giá chất lượng:** 30–50 nhiệm vụ cố định, mỗi nhiệm vụ chạy 3 lần, báo tỉ lệ đạt và chi phí.

## 9. Bảo mật

| Mối đe dọa | Biện pháp |
|---|---|
| Prompt injection qua tool hoặc web | Coi kết quả tool là dữ liệu; quyền do capability quyết định, không do lời trong prompt |
| Agent lừa agent khác làm hộ | Tin nhắn mang danh tính người gửi; người nhận dùng quyền của mình, không nhận quyền từ tin nhắn |
| Nhiễm độc bộ nhớ | Ghi nguồn gốc; mục từ nguồn không tin cậy phải qua duyệt trước khi dùng chung |
| Lộ secret | Agent chỉ thấy tên secret; gateway thay giá trị lúc gọi |
| Bom sinh agent | Giới hạn số con, độ sâu cây, ngân sách theo cây |
| Dữ liệu lẫn giữa tenant | `tenant_id` trong mọi khóa, bật Row Level Security ở PostgreSQL |

## 10. Quan sát

Mỗi run là một trace; mỗi syscall là một span có model, token, chi phí, quyết định policy. Dashboard: run theo trạng thái, chi phí mỗi phút, tuổi hàng đợi, tỉ lệ 429, tỉ lệ đọc cache, số việc chờ người duyệt. Cảnh báo khi tốc độ tiêu tiền tăng bất thường.

## 11. Rủi ro

| Rủi ro | Giảm thiểu |
|---|---|
| SDK Rust của Temporal còn mới | Trait `DurableRuntime`; spike Phase 0 quyết định |
| Workflow không tất định | Cấm I/O trong `ao-runtime` bằng lint và cấu trúc crate; replay test trong CI |
| Phạm vi quá rộng | Phase 1–3 đã là sản phẩm dùng được. Phase 4 chỉ làm khi có nhu cầu thật |
| Tốn tiền API | Mặc định dùng mock, trần ngân sách cho cả môi trường phát triển |

## 12. Bắt đầu

```bash
# WSL: PostgreSQL và nats-server hiện đang chạy sẵn, chú ý trùng cổng 5432 và 4222
docker compose -f deploy/compose/dev.yml up -d temporal
cargo add temporalio-sdk temporalio-client --package ao-temporal
```

**Việc đầu tiên:** P0.2. Kết quả spike Temporal quyết định cấu trúc của cả dự án.

**Liên quan dự án khác:** đội agent của Autonomous Software Engineering Agent là khối lượng công việc thật đầu tiên chạy trên nền này. RustPilot có thể trở thành một tool MCP.

## 13. Nguồn

- [Temporal Rust SDK GA](https://temporal.io/blog/build-durable-applications-rust-temporal-rust-sdk-now-generally-available), [mã nguồn SDK](https://github.com/temporalio/sdk-rust)
- [Thay đổi của MCP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/changelog), [rmcp](https://github.com/modelcontextprotocol/rust-sdk)
- [A2A](https://github.com/a2aproject/A2A), [ra2a](https://docs.rs/crate/ra2a/latest)
