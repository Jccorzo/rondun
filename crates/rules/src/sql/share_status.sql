CASE WHEN home = 'machine' THEN 'only_here'
     WHEN upload = 'accepted' THEN 'shared'
     WHEN upload = 'refused' THEN 'refused'
     ELSE 'waiting' END
