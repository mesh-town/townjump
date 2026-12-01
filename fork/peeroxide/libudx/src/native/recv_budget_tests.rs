use super::*;

#[test]
fn counter_adds_and_subtracts_and_never_wraps() {
    let b = RecvBudget::new(100);
    b.add(30);
    b.add(20);
    assert_eq!((b.limit(), b.used()), (100, 50));
    b.sub(10);
    assert_eq!(b.used(), 40);
    b.sub(1000);
    assert_eq!(b.used(), 0);
}
