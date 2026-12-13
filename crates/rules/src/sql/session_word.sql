CASE WHEN session = 'taken_over' THEN 'taken_over'
     WHEN session IN ('ended','revoked','lapsed') THEN 'ended'
     WHEN NOT fresh THEN 'quiet'
     WHEN session = 'working' THEN 'working'
     WHEN session = 'idle' THEN 'waiting'
     ELSE 'stopped' END
