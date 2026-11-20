# 16. Keep parsing on CPU; GPU offload rejected for this workload

- **Status:** Rejected — отклонено **предложение** перенести парсинг на GPU
  (пользователь, 20.11.2026). Действующее решение, зафиксированное телом
  этого ADR: «парсинг/экспорт остаются на CPU» — подтверждено и является
  поведением проекта.
- **Date:** 2026-11-19 (обновлён 2026-11-20)
- **Deciders:** @Githab-capibara
- **Related:** [../design/01-migration-and-performance-plan.md](../design/01-migration-and-performance-plan.md)

## Context

The user asked to move as much load as possible to the machine's Intel GPU,
reasoning that "Chromium is already optimized exactly for this CPU". Hardware
reconnaissance on this machine (18–19.11.2026):

| Component | Fact | Consequence |
|---|---|---|
| CPU | i7-6820HQ, 4C/8T, Skylake-H, AVX2/FMA/BMI2, **no AVX-512**, governor `powersave` | SIMD work belongs on CPU |
| Intel HD 530 | `/dev/dri/renderD129`, Vulkan 1.4.354 via Mesa ANV; `maxComputeSharedMemorySize = 49152`, 1024 invocations/group, subgroup 32; `VK_KHR_shader_atomic_int64` + `variable_pointers` present | only Vulkan compute available |
| OpenCL / Level Zero | **not installed** (no `clinfo`, `intel-compute-runtime`, NEO) | no standard compute stack |
| Quadro M4000M | driver loaded (`nvidia-smi` live) but **not enumerated as a Vulkan device** by `vulkaninfo`; **no CUDA toolchain** (`nvcc` absent) | CUDA only after installing a GB-scale toolkit |
| Chromium 155 | fast here via **iGPU rasterization + VAAPI video** — pixels, not parsing | the project is deliberately browserless (spec, README) |

Measured workload shape (see design doc §2): a catalog page is 30–118 KB;
parsing the 118 KB node is 219 µs; the whole CPU cycle of a page is
0.6–6.3 ms; and at `req_per_min = 30` the process waits seconds on the network
for each request — >99 % of the time it is idle.

## Decision

Keep JSON parsing, filtering, storage and export on the CPU. Tune the machine
for the CPU instead:

- `target-cpu=native` (Skylake → AVX2) for local builds via `.cargo/config.toml`
  or `RUSTFLAGS`; CI/release builds stay portable;
- keep the release profile `opt-level=3`, `lto = true` (fat — better than
  `thin`), `codegen-units = 1` (already);
- use `std::thread::scope`/rayon for parse and export across URLs — measured
  ×1.98–2.25 speedup on 4 pages with 4 threads on the 4 physical cores;
- recommend governor `performance` to the user as a system change (out of repo
  scope);
- leave a documented, gated path to Vulkan compute (`ash`/`wgpu`) or CUDA for
  the day the workload becomes batch-parallel (§4.4 of the design doc).

## Consequences

- **Easier:** no GPU dependency, no new unsafe/FFI surface, no dual-backend
  maintenance; every optimization here is measurable with the existing bench
  examples.
- **Easier:** the ×2 scaling of threads is available now and is larger than
  anything HD 530 (24 EU, 48 KB shared memory) could deliver on this data.
- **Harder:** if the product later ingests thousands of pages per second, the
  design doc records the conditions and the route to revisit (Vulkan compute
  first, CUDA second).
- **Given up:** GPU offload of the current parser — the overhead alone (buffer
  copies, pipeline compile, sync) exceeds the 220 µs–6 ms job it would
  accelerate; the job is branchy byte parsing with irregular control flow, the
  worst case for Gen9.
- **Migration:** none. No code change results from this ADR other than build
  flags (optional, documented).

## Alternatives considered

- **Option A: GPU-parse via Vulkan compute on HD 530 now** — rejected: OpenCL
  absent, and a hand-written compute pipeline for a workload smaller than its
  overhead cannot pay off on 24 EU / 48 KB local memory.
- **Option B: CUDA on Quadro M4000M** — rejected: no toolchain, device not even
  visible to Vulkan; installing the toolkit to speed up milliseconds of work is
  the wrong trade.
- **Option C: VAAPI/video-offload rationale** — rejected as irrelevant: VA-API
  is media decode; our payload is JSON/HTML text.
- **Option D: "Chromium already uses the GPU, so we should too"** — rejected:
  Chromium spends GPU on rasterization/compositing, which this project does not
  do (no browser by design).