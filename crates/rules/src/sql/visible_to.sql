CASE WHEN private_to IS NULL THEN TRUE
     WHEN private_to = reader THEN TRUE
     ELSE FALSE END
