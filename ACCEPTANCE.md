# Acceptance

Criteria of each piece of work are in `.harness/tasks`. These scenarios cut
across them. A scenario is met when its tests pass on the platform in question;
the last column is what they do not show.

| Scenario | Played by | Open |
| --- | --- | --- |
| Ordinary coding agent | `sessions.rs::standalone_and_scripted_use`, `loop.rs::file_work_in_korean_paths_with_approval` | Scripted model |
| Background coding with detach and attach | `sessions.rs::background_work_survives_detach_and_daemon_restart` |  |
| Persistent operations | `operations.rs::monitoring_survives_a_killed_daemon_and_ends_in_a_report` | Minutes, not days |
| Concurrent sessions | `sessions.rs::worktrees_isolate_and_workspaces_coordinate`, `tasks.rs::order_dependencies_deadlines_and_slots` |  |
| Remote development over SSH | `ssh.rs::remote_work_over_ssh`, `ssh_windows.rs::remote_work_on_a_windows_host` | Linux to Linux and Windows to Windows on loopback; between the two systems it was not tried |
| Development in Kubernetes | `kubernetes.rs::remote_work_in_a_pod` | See task R-02 |
| Self-healing | `operations.rs::repeated_crashes_lead_to_safe_mode`, `service.rs::the_service_manager_supervises_the_daemon` |  |
| Korean interaction | `sessions.rs::conversation_with_approval_question_and_korean` |  |
| Local dashboard | `dashboard.rs::attach_and_return_while_work_continues` |  |
| Several hosts, remote background work | `dashboard.rs::several_hosts_and_a_broken_one` | Hosts are daemons on one machine |
| Incident on a production host with approval | `dashboard.rs::a_production_incident_is_handled_from_here`, `dashboard.rs::destructive_requests_need_a_deliberate_answer`, `dashboard.rs::an_approval_closed_elsewhere_cannot_be_answered` | Hosts are daemons on one machine |
| Network disruption | `ssh.rs::remote_work_over_ssh`, `dashboard.rs::lost_connection_makes_states_old_and_monitors_unknown` |  |
| Scale and reliability | `dashboard.rs::scale`, `measure.rs::measure` | 50 hosts are simulated |
