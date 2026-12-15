# LS Code Python SDK

Zero-dependency Python 3.9+ client for embedding LS Code (`lscode serve`) in scripts, CI pipelines, and backend automations.

## Quick Start

```python
import os
from lscode_sdk import LSCodeClient

client = LSCodeClient(
    base_url="http://127.0.0.1:4096",
    token=os.environ["LSCODE_SERVE_TOKEN"],
)

print(client.health())
hits = client.search_memory("database migrations")
print(hits)
```
