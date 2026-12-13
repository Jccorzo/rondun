(a = b
 OR (substr(a, length(a)) = '/' AND substr(b, 1, length(a)) = a)
 OR (substr(b, length(b)) = '/' AND substr(a, 1, length(b)) = b))
