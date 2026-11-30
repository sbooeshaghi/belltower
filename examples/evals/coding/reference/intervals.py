def merge_intervals(intervals):
    pairs = []
    for pair in intervals:
        if not isinstance(pair, (list, tuple)) or len(pair) != 2:
            raise ValueError('expected pair')
        a, b = pair
        if type(a) is not int or type(b) is not int or a > b:
            raise ValueError('invalid endpoints')
        pairs.append((a,b))
    result = []
    for a,b in sorted(pairs):
        if result and a <= result[-1][1]:
            result[-1] = (result[-1][0], max(result[-1][1],b))
        else: result.append((a,b))
    return result
