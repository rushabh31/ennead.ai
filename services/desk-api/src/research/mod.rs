//! Owner: task A. Research helpers; tests may live here or in the route modules.
pub mod role_output;

#[cfg(test)]
mod evidence;
#[cfg(test)]
mod fix_r3_models;
#[cfg(test)]
mod fix_research;

#[cfg(all(test, feature = "testkit"))]
mod tests;

#[cfg(all(test, feature = "testkit"))]
mod team_questions;

#[cfg(all(test, feature = "testkit"))]
mod agent_exit;

#[cfg(all(test, feature = "testkit"))]
mod funnel;
