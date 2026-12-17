CASE WHEN state <> 'begun' THEN state
     WHEN time_left THEN 'begun'
     ELSE 'expired' END
