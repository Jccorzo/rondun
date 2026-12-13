CASE WHEN state = 'purged' THEN 'gone'
     WHEN NOT owner_allowed THEN 'gone'
     WHEN state = 'deleted' AND NOT delete_left THEN 'gone'
     ELSE state END
