// SPDX-License-Identifier: GPL-3.0-only
//! Host unit tests for the kernel parallel `BOOT_DAG` organ startup wave planner.

#[path = "../kernel/src/boot_dag.rs"]
mod boot_dag;
use boot_dag::*;

#[test]
fn real_sexos_organ_boot_graph() {
    // Wave 0 independent roots: sexdisplay, sexdrive, sexnet, sexbell, sexinput
    // Wave 1: sexfiles (<- sexdrive), silk-shell (<- sexdisplay, sexinput)
    // Wave 2: silkbar (<- silk-shell, sexnet, sexbell), collar (<- silk-shell, sexfiles)
    let mut dag = BootDag::new();
    let sexdisplay = dag.add(0, 80).unwrap();
    let sexdrive = dag.add(0, 60).unwrap();
    let sexnet = dag.add(0, 90).unwrap();
    let sexbell = dag.add(0, 30).unwrap();
    let sexinput = dag.add(0, 25).unwrap();
    let sexfiles = dag.add(1 << sexdrive, 70).unwrap();
    let silk_shell = dag.add((1 << sexdisplay) | (1 << sexinput), 110).unwrap();
    let silkbar = dag.add((1 << silk_shell) | (1 << sexnet) | (1 << sexbell), 40).unwrap();
    let collar = dag.add((1 << silk_shell) | (1 << sexfiles), 50).unwrap();

    assert_eq!(dag.len(), 9);
    assert!(!dag.is_empty());

    let plan = dag.plan_waves().unwrap();
    assert_eq!(plan.organ_count(), 9);
    assert_eq!(plan.wave_count(), 3);
    assert_eq!(
        plan.waves(),
        &[
            (1 << sexdisplay) | (1 << sexdrive) | (1 << sexnet) | (1 << sexbell) | (1 << sexinput),
            (1 << sexfiles) | (1 << silk_shell),
            (1 << silkbar) | (1 << collar),
        ]
    );
    assert_eq!(plan.wave(3), 0);
    assert_eq!(plan.max_parallelism(), 5);
    assert_eq!(plan.serial_ms(), 555);
    // Critical path: sexdisplay(80) -> silk-shell(110) -> collar(50) = 240ms
    assert_eq!(plan.critical_path_ms(), 240);
    // Wave-synchronized barrier: max(90) + max(110) + max(50) = 250ms
    assert_eq!(plan.wave_barrier_ms(), 250);
    // (555 - 240) * 100 / 555 = 56%
    assert_eq!(plan.speedup_pct(), 56);
}

#[test]
fn diamond_dependency_and_asymmetric_critical_path() {
    // Diamond: A(15) -> {B(50), C(10)} -> D(25)
    let specs = [
        OrganSpec::new(0, 15),
        OrganSpec::new(1 << 0, 50),
        OrganSpec::new(1 << 0, 10),
        OrganSpec::new((1 << 1) | (1 << 2), 25),
    ];
    let plan = plan_waves(&specs).unwrap();
    assert_eq!(plan.waves(), &[1 << 0, (1 << 1) | (1 << 2), 1 << 3]);
    assert_eq!(plan.serial_ms(), 100);
    assert_eq!(plan.critical_path_ms(), 90);
    assert_eq!(plan.wave_barrier_ms(), 90);
    assert_eq!(plan.speedup_pct(), 10);
    assert_eq!(plan.max_parallelism(), 2);

    // Asymmetric: A(10) -> C(10) alongside slow independent root B(100)
    // True DAG critical path is 100ms, while wave-barrier time is 100 + 10 = 110ms.
    let asym = [
        OrganSpec::new(0, 10),
        OrganSpec::new(0, 100),
        OrganSpec::new(1 << 0, 10),
    ];
    let aplan = plan_waves(&asym).unwrap();
    assert_eq!(aplan.waves(), &[(1 << 0) | (1 << 1), 1 << 2]);
    assert_eq!(aplan.serial_ms(), 120);
    assert_eq!(aplan.critical_path_ms(), 100);
    assert_eq!(aplan.wave_barrier_ms(), 110);
    assert_eq!(aplan.speedup_pct(), 16);
}

#[test]
fn cycle_rejection_direct_indirect_and_partial() {
    // 2-node cycle: 0 <-> 1
    let two_cycle = [OrganSpec::new(1 << 1, 10), OrganSpec::new(1 << 0, 10)];
    assert_eq!(plan_waves(&two_cycle), Err(DagError::Cycle));

    // 3-node cycle: 0 -> 1 -> 2 -> 0
    let three_cycle = [
        OrganSpec::new(1 << 2, 10),
        OrganSpec::new(1 << 0, 20),
        OrganSpec::new(1 << 1, 30),
    ];
    assert_eq!(plan_waves(&three_cycle), Err(DagError::Cycle));

    // Valid root 0 feeding into a 1 <-> 2 cycle
    let partial_cycle = [
        OrganSpec::new(0, 5),
        OrganSpec::new((1 << 0) | (1 << 2), 10),
        OrganSpec::new(1 << 1, 15),
    ];
    assert_eq!(plan_waves(&partial_cycle), Err(DagError::Cycle));
}

#[test]
fn self_and_out_of_range_and_capacity_errors() {
    // Self-dependency on organ 0
    assert_eq!(plan_waves(&[OrganSpec::new(1 << 0, 10)]), Err(DagError::SelfDependency(0)));
    // Self-dependency on organ 2
    let self2 = [
        OrganSpec::new(0, 5),
        OrganSpec::new(1 << 0, 5),
        OrganSpec::new((1 << 1) | (1 << 2), 5),
    ];
    assert_eq!(plan_waves(&self2), Err(DagError::SelfDependency(2)));

    // Out-of-range dependency bit 3 in a 3-organ graph
    let oor = [
        OrganSpec::new(0, 5),
        OrganSpec::new(1 << 0, 5),
        OrganSpec::new(1 << 3, 5),
    ];
    assert_eq!(plan_waves(&oor), Err(DagError::OutOfRangeDep { organ: 2, dep: 3 }));

    // High bit 31 out of range in a 2-organ graph
    let oor31 = [OrganSpec::new(0, 5), OrganSpec::new(1u32 << 31, 5)];
    assert_eq!(plan_waves(&oor31), Err(DagError::OutOfRangeDep { organ: 1, dep: 31 }));

    // Exceeding MAX_ORGANS via slice and BootDag::add
    let too_many = [OrganSpec::new(0, 1); MAX_ORGANS + 1];
    assert_eq!(plan_waves(&too_many), Err(DagError::TooManyOrgans));

    let mut dag = BootDag::default();
    for _ in 0..MAX_ORGANS {
        assert!(dag.add(0, 1).is_ok());
    }
    assert_eq!(dag.add(0, 1), Err(DagError::TooManyOrgans));
}

#[test]
fn empty_serial_chain_and_max_32_organs() {
    let empty = plan_waves(&[]).unwrap();
    assert_eq!(empty.organ_count(), 0);
    assert_eq!(empty.wave_count(), 0);
    assert_eq!(empty.waves(), &[]);
    assert_eq!(empty.serial_ms(), 0);
    assert_eq!(empty.critical_path_ms(), 0);
    assert_eq!(empty.speedup_pct(), 0);
    assert_eq!(empty.max_parallelism(), 0);

    // 32-organ serial chain: 0 -> 1 -> ... -> 31
    let mut chain = [OrganSpec::new(0, 10); MAX_ORGANS];
    for i in 1..MAX_ORGANS {
        chain[i].deps_mask = 1u32 << (i - 1);
    }
    let cplan = plan_waves(&chain).unwrap();
    assert_eq!(cplan.organ_count(), 32);
    assert_eq!(cplan.wave_count(), 32);
    assert_eq!(cplan.serial_ms(), 320);
    assert_eq!(cplan.critical_path_ms(), 320);
    assert_eq!(cplan.speedup_pct(), 0);
    assert_eq!(cplan.max_parallelism(), 1);
    for i in 0..MAX_ORGANS {
        assert_eq!(cplan.wave(i), 1u32 << i);
    }

    // 32 independent organs with u16::MAX est_ms (overflow-safe)
    let all_par = [OrganSpec::new(0, u16::MAX); MAX_ORGANS];
    let pplan = plan_waves(&all_par).unwrap();
    assert_eq!(pplan.wave_count(), 1);
    assert_eq!(pplan.wave(0), u32::MAX);
    assert_eq!(pplan.serial_ms(), 32u32 * (u16::MAX as u32));
    assert_eq!(pplan.critical_path_ms(), u16::MAX as u32);
    // (31 / 32) * 100 = 96%
    assert_eq!(pplan.speedup_pct(), 96);
    assert_eq!(pplan.max_parallelism(), 32);
}

#[test]
fn forward_dependency_order_invariance() {
    // Organ 0 depends on 2, organ 2 depends on 1, organ 1 is root
    let specs = [
        OrganSpec::new(1 << 2, 30),
        OrganSpec::new(0, 10),
        OrganSpec::new(1 << 1, 20),
    ];
    let plan = plan_waves(&specs).unwrap();
    assert_eq!(plan.waves(), &[1 << 1, 1 << 2, 1 << 0]);
    assert_eq!(plan.serial_ms(), 60);
    assert_eq!(plan.critical_path_ms(), 60);
    assert_eq!(plan.speedup_pct(), 0);
}
