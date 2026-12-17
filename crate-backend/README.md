# lamprey-backend

the main monolith. provides rest/http and websocket apis.

## Linux memory metrics

Scrape `GET /metrics` on the metrics listener with full scope and the
`ServerMetrics` permission. The three gauges share a jemalloc snapshot refreshed
on demand at most once every five seconds. Failed samples are omitted.

- `jemalloc_allocated_bytes`: bytes currently allocated to the application.
- `jemalloc_active_bytes`: pages backing allocations, in bytes. A widening gap
  above allocated can indicate fragmentation or partially used pages.
- `jemalloc_resident_bytes`: jemalloc's estimate including metadata and unused
  dirty pages. It can count pages that haven't been touched.

Compare these trends with `process_resident_memory_bytes`, the OS-reported RSS
for the whole process, including stacks, code and other mappings. Don't add the
figures together or treat a gap alone as evidence of a leak.
