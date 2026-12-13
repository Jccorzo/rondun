CASE WHEN state <> 'stored' THEN state
     WHEN among_newest OR within_keep THEN 'stored'
     ELSE 'expired' END
