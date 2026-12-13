CASE WHEN state <> 'active' THEN state
     WHEN NOT source_live THEN 'source_gone'
     WHEN NOT maker_is_member THEN 'lapsed'
     ELSE 'active' END
