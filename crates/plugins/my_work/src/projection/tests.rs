use super::*;
use std::collections::BTreeMap;

fn id(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn d(text: &str) -> LocalDate {
    LocalDate::parse(text).unwrap()
}

fn snapshot(
    company_id: Uuid,
    task_id: Uuid,
    assignee_id: Uuid,
    due_on: Option<&str>,
    completed: bool,
    revision: i64,
) -> TaskSnapshot {
    TaskSnapshot {
        company_id,
        task_id,
        assignee_id,
        due_on: due_on.map(d),
        completed,
        revision,
    }
}

fn apply_invalidation(
    store: &mut BTreeMap<Uuid, ProjectionState>,
    company_id: Uuid,
    invalidation: TaskInvalidation,
    current: CurrentTaskState,
) -> Result<ProjectionUpdate, RejectionReason> {
    let existing = store.get(&invalidation.task_id);
    let update = decide_invalidation(company_id, invalidation, current, existing)?;
    store.insert(invalidation.task_id, update.into_state());
    Ok(update)
}

fn apply_reconciliation(
    store: &mut BTreeMap<Uuid, ProjectionState>,
    company_id: Uuid,
    task_id: Uuid,
    current: CurrentTaskState,
) -> Result<ProjectionUpdate, RejectionReason> {
    let existing = store.get(&task_id);
    let update = decide_reconciliation(company_id, task_id, current, existing)?;
    store.insert(task_id, update.into_state());
    Ok(update)
}

#[test]
fn applies_live_invalidation_and_reconciliation_including_boundaries() {
    let company = id(1);
    let task_a = id(10);
    let task_b = id(11);
    let alice = id(100);

    // Minimum valid revision (1) via TaskReferenceV1 conversion, with Some due date.
    let reference = TaskReferenceV1::new(company, 1).unwrap();
    let inv_a = TaskInvalidation::from_reference(task_a, reference);
    let snap_a = snapshot(company, task_a, alice, Some("2026-12-22"), false, 1);
    let update_a =
        decide_invalidation(company, inv_a, CurrentTaskState::Present(snap_a), None).unwrap();
    assert_eq!(
        update_a,
        ProjectionUpdate::Upsert(ProjectedTask {
            company_id: company,
            task_id: task_a,
            assignee_id: alice,
            due_on: Some(d("2026-12-22")),
            revision: 1,
        })
    );
    assert_eq!(update_a.revision(), 1);
    assert!(update_a.into_state().is_active());

    // Legacy reconciliation with undated task and i64::MAX revision boundary.
    let snap_b = snapshot(company, task_b, alice, None, false, i64::MAX);
    let update_b =
        decide_reconciliation(company, task_b, CurrentTaskState::Present(snap_b), None).unwrap();
    assert_eq!(
        update_b,
        ProjectionUpdate::Upsert(ProjectedTask {
            company_id: company,
            task_id: task_b,
            assignee_id: alice,
            due_on: None,
            revision: i64::MAX,
        })
    );

    // Coalesced read: invalidation rev=2 reads newer snapshot rev=3 -> advances to rev=3.
    let state_a = update_a.into_state();
    let inv_coalesced = TaskInvalidation {
        company_id: company,
        task_id: task_a,
        revision: 2,
    };
    let snap_coalesced = snapshot(company, task_a, alice, Some("2026-12-24"), false, 3);
    let updated = decide_invalidation(
        company,
        inv_coalesced,
        CurrentTaskState::Present(snap_coalesced),
        Some(&state_a),
    )
    .unwrap();
    assert_eq!(updated.revision(), 3);
    assert_eq!(
        updated.into_state().active().unwrap().due_on,
        Some(d("2026-12-24"))
    );

    // Follow-up rev=3 event after coalesced read is rejected as duplicate.
    let dup = decide_invalidation(
        company,
        TaskInvalidation {
            company_id: company,
            task_id: task_a,
            revision: 3,
        },
        CurrentTaskState::Present(snap_coalesced),
        Some(&updated.into_state()),
    );
    assert_eq!(dup, Err(RejectionReason::DuplicateRevision));
}

#[test]
fn replaces_assignment_on_higher_revision_and_ignores_old_assignee_events() {
    let company = id(1);
    let task = id(10);
    let alice = id(100);
    let bob = id(101);
    let mut store = BTreeMap::new();

    // Revision 1 assigns task to Alice.
    apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: task,
            revision: 1,
        },
        CurrentTaskState::Present(snapshot(company, task, alice, Some("2026-12-21"), false, 1)),
    )
    .unwrap();

    // Revision 2 reassigns the same task to Bob and changes its due date.
    apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: task,
            revision: 2,
        },
        CurrentTaskState::Present(snapshot(company, task, bob, Some("2026-12-25"), false, 2)),
    )
    .unwrap();

    // Only Bob holds the task; Alice's assignment was replaced, not duplicated.
    let active_for_alice: Vec<_> = store
        .values()
        .filter_map(|s| s.active())
        .filter(|t| t.assignee_id == alice)
        .collect();
    let active_for_bob: Vec<_> = store
        .values()
        .filter_map(|s| s.active())
        .filter(|t| t.assignee_id == bob)
        .collect();
    assert!(active_for_alice.is_empty());
    assert_eq!(
        active_for_bob,
        vec![&ProjectedTask {
            company_id: company,
            task_id: task,
            assignee_id: bob,
            due_on: Some(d("2026-12-25")),
            revision: 2,
        }]
    );

    // Out-of-order stale event rev=1 pointing to Alice cannot overwrite Bob's rev=2.
    let stale = apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: task,
            revision: 1,
        },
        CurrentTaskState::Present(snapshot(company, task, alice, Some("2026-12-21"), false, 1)),
    );
    assert_eq!(stale, Err(RejectionReason::StaleRevision));
    assert_eq!(store[&task].active().unwrap().assignee_id, bob);

    // Legacy reconciliation at rev=3 can also replace assignment cleanly.
    apply_reconciliation(
        &mut store,
        company,
        task,
        CurrentTaskState::Present(snapshot(company, task, alice, Some("2026-12-26"), false, 3)),
    )
    .unwrap();
    assert_eq!(store[&task].active().unwrap().assignee_id, alice);
    assert_eq!(store[&task].revision(), 3);
}

#[test]
fn handles_out_of_order_delivery_and_prevents_stale_resurrection_after_completion_and_deletion() {
    let company = id(1);
    let completed_task = id(10);
    let deleted_task = id(11);
    let out_of_order_task = id(12);
    let alice = id(100);
    let bob = id(101);
    let mut store = BTreeMap::new();

    // 1) Active task completed at rev=2 -> removed, retaining removal revision 2.
    apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: completed_task,
            revision: 1,
        },
        CurrentTaskState::Present(snapshot(
            company,
            completed_task,
            alice,
            Some("2026-12-22"),
            false,
            1,
        )),
    )
    .unwrap();
    let removed = apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: completed_task,
            revision: 2,
        },
        CurrentTaskState::Present(snapshot(
            company,
            completed_task,
            alice,
            Some("2026-12-22"),
            true,
            2,
        )),
    )
    .unwrap();
    assert_eq!(
        removed,
        ProjectionUpdate::Remove(RemovedTask {
            company_id: company,
            task_id: completed_task,
            revision: 2,
        })
    );
    assert!(store[&completed_task].is_removed());
    assert_eq!(store[&completed_task].revision(), 2);

    // Out-of-order rev=1 update and duplicate rev=2 cannot resurrect completed_task.
    assert_eq!(
        apply_invalidation(
            &mut store,
            company,
            TaskInvalidation {
                company_id: company,
                task_id: completed_task,
                revision: 1,
            },
            CurrentTaskState::Present(snapshot(
                company,
                completed_task,
                alice,
                Some("2026-12-22"),
                false,
                1,
            )),
        ),
        Err(RejectionReason::StaleRevision)
    );
    assert_eq!(
        apply_reconciliation(
            &mut store,
            company,
            completed_task,
            CurrentTaskState::Present(snapshot(
                company,
                completed_task,
                alice,
                Some("2026-12-22"),
                false,
                1,
            )),
        ),
        Err(RejectionReason::StaleRevision)
    );
    assert_eq!(
        apply_invalidation(
            &mut store,
            company,
            TaskInvalidation {
                company_id: company,
                task_id: completed_task,
                revision: 2,
            },
            CurrentTaskState::Present(snapshot(
                company,
                completed_task,
                alice,
                Some("2026-12-22"),
                true,
                2,
            )),
        ),
        Err(RejectionReason::DuplicateRevision)
    );
    assert!(store[&completed_task].is_removed());

    // 2) Deletion arrives out of order before creation (store starts empty for deleted_task).
    apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: deleted_task,
            revision: 4,
        },
        CurrentTaskState::Deleted,
    )
    .unwrap();
    assert!(store[&deleted_task].is_removed());
    assert_eq!(store[&deleted_task].revision(), 4);

    // Delayed creation rev=1 and update rev=3 are rejected; deletion rev=4 holds.
    for old_rev in [1, 3] {
        assert_eq!(
            apply_invalidation(
                &mut store,
                company,
                TaskInvalidation {
                    company_id: company,
                    task_id: deleted_task,
                    revision: old_rev,
                },
                CurrentTaskState::Present(snapshot(
                    company,
                    deleted_task,
                    alice,
                    Some("2026-12-22"),
                    false,
                    old_rev,
                )),
            ),
            Err(RejectionReason::StaleRevision)
        );
    }
    assert!(store[&deleted_task].is_removed());

    // Completing then deleting at higher revision advances retained removal revision.
    apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: completed_task,
            revision: 3,
        },
        CurrentTaskState::Deleted,
    )
    .unwrap();
    assert_eq!(store[&completed_task].revision(), 3);

    // 3) Out-of-order assignment rev=3 arrives first, then rev=1 and rev=2 are rejected.
    apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: out_of_order_task,
            revision: 3,
        },
        CurrentTaskState::Present(snapshot(
            company,
            out_of_order_task,
            bob,
            Some("2026-12-29"),
            false,
            3,
        )),
    )
    .unwrap();
    assert_eq!(
        apply_invalidation(
            &mut store,
            company,
            TaskInvalidation {
                company_id: company,
                task_id: out_of_order_task,
                revision: 2,
            },
            CurrentTaskState::Present(snapshot(
                company,
                out_of_order_task,
                alice,
                Some("2026-12-20"),
                false,
                2,
            )),
        ),
        Err(RejectionReason::StaleRevision)
    );
    assert_eq!(store[&out_of_order_task].active().unwrap().assignee_id, bob);
}

#[test]
fn allows_reopen_on_higher_revision_and_rejects_prior_completion() {
    let company = id(1);
    let task = id(20);
    let alice = id(100);
    let bob = id(101);
    let mut store = BTreeMap::new();

    // Created at rev=1, completed at rev=2 -> removed with revision 2.
    apply_reconciliation(
        &mut store,
        company,
        task,
        CurrentTaskState::Present(snapshot(company, task, alice, Some("2026-12-20"), false, 1)),
    )
    .unwrap();
    apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: task,
            revision: 2,
        },
        CurrentTaskState::Present(snapshot(company, task, alice, Some("2026-12-20"), true, 2)),
    )
    .unwrap();
    assert!(store[&task].is_removed());

    // Reopened at rev=3 and reassigned to Bob -> active again at rev=3.
    let reopened = apply_invalidation(
        &mut store,
        company,
        TaskInvalidation {
            company_id: company,
            task_id: task,
            revision: 3,
        },
        CurrentTaskState::Present(snapshot(company, task, bob, Some("2026-12-28"), false, 3)),
    )
    .unwrap();
    assert_eq!(
        reopened,
        ProjectionUpdate::Upsert(ProjectedTask {
            company_id: company,
            task_id: task,
            assignee_id: bob,
            due_on: Some(d("2026-12-28")),
            revision: 3,
        })
    );
    assert!(store[&task].is_active());

    // Replayed completion rev=2 cannot re-remove the reopened rev=3 task.
    assert_eq!(
        apply_invalidation(
            &mut store,
            company,
            TaskInvalidation {
                company_id: company,
                task_id: task,
                revision: 2,
            },
            CurrentTaskState::Present(snapshot(company, task, alice, Some("2026-12-20"), true, 2)),
        ),
        Err(RejectionReason::StaleRevision)
    );
    assert_eq!(store[&task].active().unwrap().revision, 3);
    assert_eq!(store[&task].active().unwrap().assignee_id, bob);

    // Reopen via legacy reconciliation from a completed tombstone works too.
    apply_reconciliation(
        &mut store,
        company,
        task,
        CurrentTaskState::Present(snapshot(company, task, bob, Some("2026-12-28"), true, 4)),
    )
    .unwrap();
    assert!(store[&task].is_removed());
    apply_reconciliation(
        &mut store,
        company,
        task,
        CurrentTaskState::Present(snapshot(company, task, alice, Some("2026-12-30"), false, 5)),
    )
    .unwrap();
    assert_eq!(store[&task].active().unwrap().assignee_id, alice);
    assert_eq!(store[&task].revision(), 5);
}

#[test]
fn rejects_zero_negative_and_duplicate_revisions_in_both_modes() {
    let company = id(1);
    let task = id(30);
    let alice = id(100);

    for bad_rev in [0, -1, i64::MIN] {
        // Invalid invalidation revision.
        assert_eq!(
            decide_invalidation(
                company,
                TaskInvalidation {
                    company_id: company,
                    task_id: task,
                    revision: bad_rev,
                },
                CurrentTaskState::Present(snapshot(
                    company,
                    task,
                    alice,
                    Some("2026-12-22"),
                    false,
                    1,
                )),
                None,
            ),
            Err(RejectionReason::InvalidRevision)
        );
        // Invalid invalidation revision on deletion.
        assert_eq!(
            decide_invalidation(
                company,
                TaskInvalidation {
                    company_id: company,
                    task_id: task,
                    revision: bad_rev,
                },
                CurrentTaskState::Deleted,
                None,
            ),
            Err(RejectionReason::InvalidRevision)
        );
        // Invalid snapshot revision in live invalidation.
        assert_eq!(
            decide_invalidation(
                company,
                TaskInvalidation {
                    company_id: company,
                    task_id: task,
                    revision: 1,
                },
                CurrentTaskState::Present(snapshot(
                    company,
                    task,
                    alice,
                    Some("2026-12-22"),
                    false,
                    bad_rev,
                )),
                None,
            ),
            Err(RejectionReason::InvalidRevision)
        );
        // Invalid snapshot revision in legacy reconciliation.
        assert_eq!(
            decide_reconciliation(
                company,
                task,
                CurrentTaskState::Present(snapshot(
                    company,
                    task,
                    alice,
                    Some("2026-12-22"),
                    false,
                    bad_rev,
                )),
                None,
            ),
            Err(RejectionReason::InvalidRevision)
        );
    }

    // Legacy reconciliation without a snapshot (Deleted) has no positive revision.
    assert_eq!(
        decide_reconciliation(company, task, CurrentTaskState::Deleted, None),
        Err(RejectionReason::InvalidRevision)
    );

    // Snapshot behind invalidation is rejected as stale.
    assert_eq!(
        decide_invalidation(
            company,
            TaskInvalidation {
                company_id: company,
                task_id: task,
                revision: 4,
            },
            CurrentTaskState::Present(snapshot(company, task, alice, None, false, 3)),
            None,
        ),
        Err(RejectionReason::StaleRevision)
    );

    // Duplicate revision rejected for both Active and Removed states in both modes.
    let active_existing = ProjectionState::Active(ProjectedTask {
        company_id: company,
        task_id: task,
        assignee_id: alice,
        due_on: None,
        revision: 4,
    });
    let removed_existing = ProjectionState::Removed(RemovedTask {
        company_id: company,
        task_id: task,
        revision: 4,
    });

    for existing in [&active_existing, &removed_existing] {
        assert_eq!(
            decide_invalidation(
                company,
                TaskInvalidation {
                    company_id: company,
                    task_id: task,
                    revision: 4,
                },
                CurrentTaskState::Present(snapshot(company, task, alice, None, false, 4)),
                Some(existing),
            ),
            Err(RejectionReason::DuplicateRevision)
        );
        // Even if Projects already moved ahead to rev=5, duplicate rev=4 event is refused.
        assert_eq!(
            decide_invalidation(
                company,
                TaskInvalidation {
                    company_id: company,
                    task_id: task,
                    revision: 4,
                },
                CurrentTaskState::Present(snapshot(company, task, alice, None, false, 5)),
                Some(existing),
            ),
            Err(RejectionReason::DuplicateRevision)
        );
        assert_eq!(
            decide_reconciliation(
                company,
                task,
                CurrentTaskState::Present(snapshot(company, task, alice, None, false, 4)),
                Some(existing),
            ),
            Err(RejectionReason::DuplicateRevision)
        );
    }
}

#[test]
fn rejects_cross_company_mismatched_task_and_nil_identities() {
    let company_a = id(1);
    let company_b = id(2);
    let task_1 = id(10);
    let task_2 = id(20);
    let alice = id(100);

    let valid_inv = TaskInvalidation {
        company_id: company_a,
        task_id: task_1,
        revision: 2,
    };
    let valid_snap = snapshot(company_a, task_1, alice, Some("2026-12-22"), false, 2);
    let existing_a = ProjectionState::Active(ProjectedTask {
        company_id: company_a,
        task_id: task_1,
        assignee_id: alice,
        due_on: Some(d("2026-12-22")),
        revision: 5,
    });
    let existing_b = ProjectionState::Active(ProjectedTask {
        company_id: company_b,
        task_id: task_1,
        assignee_id: alice,
        due_on: Some(d("2026-12-22")),
        revision: 5,
    });

    // Cross-company invalidation vs expected company (checked even when revision would be stale).
    assert_eq!(
        decide_invalidation(
            company_a,
            TaskInvalidation {
                company_id: company_b,
                task_id: task_1,
                revision: 2,
            },
            CurrentTaskState::Present(valid_snap),
            Some(&existing_a),
        ),
        Err(RejectionReason::CompanyMismatch)
    );
    // Cross-company snapshot vs expected company.
    assert_eq!(
        decide_invalidation(
            company_a,
            valid_inv,
            CurrentTaskState::Present(snapshot(company_b, task_1, alice, None, false, 2)),
            None,
        ),
        Err(RejectionReason::CompanyMismatch)
    );
    // Cross-company existing projection.
    assert_eq!(
        decide_invalidation(
            company_a,
            valid_inv,
            CurrentTaskState::Deleted,
            Some(&existing_b),
        ),
        Err(RejectionReason::CompanyMismatch)
    );
    // Cross-company reconciliation.
    assert_eq!(
        decide_reconciliation(
            company_a,
            task_1,
            CurrentTaskState::Present(snapshot(company_b, task_1, alice, None, false, 1)),
            None,
        ),
        Err(RejectionReason::CompanyMismatch)
    );
    assert_eq!(
        decide_reconciliation(
            company_a,
            task_1,
            CurrentTaskState::Present(valid_snap),
            Some(&existing_b),
        ),
        Err(RejectionReason::CompanyMismatch)
    );

    // Task ID mismatch across invalidation, snapshot, and existing projection.
    assert_eq!(
        decide_invalidation(
            company_a,
            valid_inv,
            CurrentTaskState::Present(snapshot(company_a, task_2, alice, None, false, 2)),
            None,
        ),
        Err(RejectionReason::TaskMismatch)
    );
    assert_eq!(
        decide_invalidation(
            company_a,
            TaskInvalidation {
                company_id: company_a,
                task_id: task_2,
                revision: 2,
            },
            CurrentTaskState::Deleted,
            Some(&existing_a),
        ),
        Err(RejectionReason::TaskMismatch)
    );
    assert_eq!(
        decide_reconciliation(
            company_a,
            task_2,
            CurrentTaskState::Present(valid_snap),
            None,
        ),
        Err(RejectionReason::TaskMismatch)
    );

    // Nil IDs are rejected.
    assert_eq!(
        decide_invalidation(
            Uuid::nil(),
            TaskInvalidation {
                company_id: Uuid::nil(),
                task_id: task_1,
                revision: 1,
            },
            CurrentTaskState::Deleted,
            None,
        ),
        Err(RejectionReason::CompanyMismatch)
    );
    assert_eq!(
        decide_invalidation(
            company_a,
            TaskInvalidation {
                company_id: company_a,
                task_id: Uuid::nil(),
                revision: 1,
            },
            CurrentTaskState::Deleted,
            None,
        ),
        Err(RejectionReason::TaskMismatch)
    );
    assert_eq!(
        decide_reconciliation(
            company_a,
            task_1,
            CurrentTaskState::Present(snapshot(company_a, task_1, Uuid::nil(), None, false, 1)),
            None,
        ),
        Err(RejectionReason::InvalidAssignee)
    );
}
