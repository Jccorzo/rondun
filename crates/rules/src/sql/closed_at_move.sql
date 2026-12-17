CASE WHEN kind = 'session' THEN state IN ('ended','taken_over','revoked') OR written_before
     WHEN kind = 'local_item' THEN state IN ('closed','gone')
     WHEN kind = 'message' THEN state <> 'open'
     WHEN kind = 'note' THEN written_before
     ELSE FALSE END
