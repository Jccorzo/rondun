CASE WHEN claim <> 'held' THEN claim
     WHEN NOT lease_left THEN 'expired'
     WHEN session IN ('working','idle') THEN 'live'
     WHEN session = 'paused' THEN 'paused'
     ELSE 'expired' END
