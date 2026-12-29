//! Store: projects.

use super::*;

impl Store {
    pub fn create_project(&self, body: &Value, actor: &Actor) -> Result<Value> {
        let id = self.tx(|inner, ts| {
            let (id, data) = model::validate_project_create(body, &inner.state, actor)?;
            append(inner, ts(), actor, &model::Entity::project(&id), "project.created", data)?;
            Ok(id)
        })?;

        Ok(json!({"project": self.get_project(&id)?}))
    }

    pub fn patch_project(&self, project_id: &str, body: &Value, actor: &Actor) -> Result<Value> {
        self.tx(|inner, ts| {
            let project = live_project(&inner.state, project_id)?.clone();
            model::may_change_project(&project, actor)?;
            let (name, watchers) = model::validate_project_patch(body)?;
            if let Some(name) = name.filter(|n| *n != project.name) {
                append(inner, ts(), actor, &model::Entity::project(project_id), "project.updated", json!({"name": name}))?;
            }
            if let Some(watchers) = watchers.filter(|w| *w != project.watchers) {
                append(inner, ts(), actor, &model::Entity::project(project_id), "project.watchers", json!({"watchers": watchers}))?;
            }
            Ok(())
        })?;

        Ok(json!({"project": self.get_project(project_id)?}))
    }

    pub fn message_project(&self, project_id: &str, body: &Value) -> Result<Value> {
        let id = self.tx(|inner, ts| {
            live_project(&inner.state, project_id)?;
            let data = model::validate_project_message(body)?;
            check_images(&inner.db, &data)?;
            append(inner, ts(), &Actor::Person, &model::Entity::project(project_id), "project.message", data)?;
            Ok(inner.db.last_insert_rowid())
        })?;
        let state = self.inner().state.clone();
        let message = state.projects[project_id].messages.iter().find(|m| m.id == id).cloned();

        Ok(json!({"message": message, "audience": model::audience(&state, project_id)}))
    }

    pub fn archive_project(&self, project_id: &str, actor: &Actor) -> Result<Value> {
        self.tx(|inner, ts| {
            model::may_change_project(live_project(&inner.state, project_id)?, actor)?;
            model::validate_project_archive(project_id, &inner.state)?;
            append(inner, ts(), actor, &model::Entity::project(project_id), "project.archived", json!({}))
        })?;

        Ok(json!({"project": self.get_project(project_id)?}))
    }

    pub fn unarchive_project(&self, project_id: &str, actor: &Actor) -> Result<Value> {
        self.tx(|inner, ts| {
            let project = any_project(&inner.state, project_id)?;
            model::may_change_project(project, actor)?;
            if project.archived_at.is_none() {
                return Err(PlateError::conflict(format!("project '{project_id}' is not archived")));
            }
            append(inner, ts(), actor, &model::Entity::project(project_id), "project.unarchived", json!({}))
        })?;

        Ok(json!({"project": self.get_project(project_id)?}))
    }

    pub fn get_project(&self, project_id: &str) -> Result<Value> {
        let inner = self.inner();

        project_json(&inner.state, any_project(&inner.state, project_id)?)
    }

    pub fn list_projects(&self, archived: bool) -> Vec<Value> {
        let inner = self.inner();
        let mut list: Vec<&model::Project> =
            inner.state.projects.values().filter(|p| model::is_live(Some(p)) != archived).collect();
        list.sort_by(|a, b| a.created_at.cmp(&b.created_at));

        list.into_iter().map(|p| project_json(&inner.state, p).expect("a project")).collect()
    }
}
