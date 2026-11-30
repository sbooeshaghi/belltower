import csv, sys, re
from decimal import Decimal

def main():
    try:
        if len(sys.argv) != 2: raise ValueError('one input required')
        totals = {}
        with open(sys.argv[1], newline='', encoding='utf-8') as stream:
            reader = csv.DictReader(stream)
            if reader.fieldnames != ['region','amount']: raise ValueError('header')
            for row in reader:
                region=(row.get('region') or '').strip()
                amount=row.get('amount') or ''
                if None in row or not region or not re.fullmatch(r'[0-9]+(?:\.[0-9]{1,2})?',amount): raise ValueError('invalid row')
                totals[region] = totals.get(region,Decimal(0)) + Decimal(amount)
        writer=csv.writer(sys.stdout,lineterminator='\n');writer.writerow(['region','total'])
        for region in sorted(totals): writer.writerow([region,format(totals[region],'.2f')])
    except (ValueError,OSError,csv.Error) as error:
        print('error: '+str(error),file=sys.stderr);return 2
    return 0
if __name__ == '__main__': raise SystemExit(main())
