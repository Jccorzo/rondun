CASE WHEN home = 'machine' THEN 'only_here'
     WHEN sync = 'synced' AND incoming THEN 'incoming'
     ELSE sync END
