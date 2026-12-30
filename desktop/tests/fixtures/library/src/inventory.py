def inventory_total(items):
    """Compute the warehouse inventory total."""
    return sum(items)

def combined_inventory(box_a, box_b):
    return inventory_total(box_a) + inventory_total(box_b)
