CASE WHEN latency_ms>=5000 AND output_tokens>=150 AND ttft_ms>0
     THEN ttft_ms*20 >= latency_ms*19 END
