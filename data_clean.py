import csv

def clean_perf_metrics(input_file, output_file):
    headers = ['timestamp', 'node_id', 'total_nodes', 'threshold', 'phase', 'duration_ms', 'duration_min']
    valid_phases = {'primes', 'dkg', 'aux', 'presign', 'sign'}
    
    cleaned_data = []
    
    with open(input_file, 'r') as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
                
            # Split CSV row by comma
            parts = line.split(',')
            
            # Basic filtering rules:
            # 1) Must have 7 fields: timestamp, party_id, n, t, phase, ms, min
            # 2) `phase` must be in valid_phases
            # 3) Numeric fields must parse
            if len(parts) == 7:
                ts, node_id, n, t, phase, ms, mmin = parts
                if phase in valid_phases:
                    try:
                        # Validate numeric fields
                        int(node_id)
                        int(n)
                        int(t)
                        int(ms)
                        float(mmin)
                        cleaned_data.append(parts)
                    except ValueError:
                        continue # Skip corrupted numeric rows

    # Write cleaned output file
    with open(output_file, 'w', newline='') as f:
        writer = csv.writer(f)
        writer.writerow(headers)
        writer.writerows(cleaned_data)

    print(f"Cleaning completed, retained {len(cleaned_data)} valid rows.")

# Usage
if __name__ == "__main__":
    clean_perf_metrics('perf_metrics.csv', 'cleaned_metrics.csv')
