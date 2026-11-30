import csv
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

URL = "http://localhost:3100/health"
INTERVAL = 1

output = Path("sprint89_results/uptime.csv")
output.parent.mkdir(parents=True, exist_ok=True)

total = 0
success = 0

print("Monitoring backend availability. Press Ctrl+C to stop.")

try:
    with output.open("w", newline="", encoding="utf-8") as file:
        writer = csv.writer(file)
        writer.writerow(["timestamp", "healthy", "response_ms", "error"])

        while True:
            start = time.perf_counter()
            healthy = False
            error = ""

            try:
                with urllib.request.urlopen(URL, timeout=2) as response:
                    healthy = response.status == 200 and response.read().strip() == b"OK"
            except Exception as exc:
                error = str(exc)

            response_ms = round((time.perf_counter() - start) * 1000, 2)
            total += 1
            success += int(healthy)

            writer.writerow([
                datetime.now(timezone.utc).isoformat(),
                healthy,
                response_ms,
                error
            ])
            file.flush()

            availability = success / total * 100
            print(
                f"\rChecks: {total} | Healthy: {success} | "
                f"Availability: {availability:.4f}%",
                end="",
                flush=True
            )

            time.sleep(INTERVAL)

except KeyboardInterrupt:
    print("\nMonitoring stopped.")

if total:
    print(f"Observed availability: {success / total * 100:.4f}%")
    print(f"Results saved to: {output}")
