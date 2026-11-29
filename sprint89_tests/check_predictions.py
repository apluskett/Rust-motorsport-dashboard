import json
from pathlib import Path

path = Path("sprint89_results/predictions_compact.jsonl")

records = 0
invalid = 0
examples = []

with path.open(encoding="utf-8") as file:
    for line_number, line in enumerate(file, 1):
        record = json.loads(line)
        records += 1

        for driver in record.get("predictions", []):
            probabilities = driver.get("position_probs", [])
            total = sum(probabilities)

            valid = (
                all(isinstance(p, (int, float)) and 0 <= p <= 1 for p in probabilities)
                and abs(total - 1.0) < 0.001
                and 0 <= driver.get("win_prob", -1) <= 1
                and 0 <= driver.get("podium_prob", -1) <= 1
            )

            if not valid:
                invalid += 1
                if len(examples) < 5:
                    examples.append(
                        f"Line {line_number}, driver {driver.get('driver_number')}"
                    )

print(f"Prediction records checked: {records}")
print(f"Invalid driver predictions: {invalid}")
print("Result:", "PASS" if records > 0 and invalid == 0 else "FAIL")

for example in examples:
    print(example)
