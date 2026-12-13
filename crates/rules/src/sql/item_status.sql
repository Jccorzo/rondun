CASE WHEN tracker <> 'open' THEN 'done'
     WHEN in_review THEN 'in_review'
     WHEN claim = 'live' THEN 'in_progress'
     WHEN claim = 'paused' THEN 'paused'
     WHEN intake = 'held' THEN 'held'
     ELSE 'ready' END
