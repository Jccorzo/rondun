CASE WHEN state <> 'offered' THEN state
     WHEN offer_left THEN 'offered'
     ELSE 'expired' END
