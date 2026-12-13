CASE WHEN state IN ('ended','taken_over','revoked') THEN state
     WHEN NOT allowed THEN 'lapsed' ELSE state END
