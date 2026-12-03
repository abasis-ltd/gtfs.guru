Test case: missing_required_field (trips.shape_id)
Expected error: shape_id is required for trips with continuous pickup or drop-off behavior
Error: trip2 has continuous_pickup=2 on a stop time and trip3 is on route2 with continuous_pickup=0, both without shape_id
