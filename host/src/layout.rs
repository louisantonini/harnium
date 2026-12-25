use crate::*;
#[derive(Default)]
pub struct Layout(pub Vec<Value>);
impl Layout {
    fn pos(&self, id: &str) -> Result<usize> {
        self.0
            .iter()
            .position(|v| v["id"] == id)
            .context("Item no longer exists")
    }
    pub fn check(&self, parent: &str) -> Result<()> {
        ensure!(
            parent.is_empty() || self.0[self.pos(parent)?]["group"] == true,
            "Unknown group"
        );
        Ok(())
    }
    pub fn add(&mut self, id: &str, parent: &str) {
        self.0.push(json!({"id":id,"parent":parent,"group":false}))
    }
    pub fn remove(&mut self, id: &str) {
        let Ok(idx) = self.pos(id) else { return };
        let parent = self.0[idx]["parent"].clone();
        let mut children = vec![];
        self.0.retain(|v| {
            if v["parent"] == id {
                let mut child = v.clone();
                child["parent"] = parent.clone();
                children.push(child);
                false
            } else {
                true
            }
        });
        let at = self.pos(id).unwrap();
        self.0.splice(at..=at, children);
    }
    pub fn operator_edit(&mut self, action: &str, key: &str, args: &Value) -> Result<Value> {
        let args = args.as_array().context("Expected workspace arguments")?;
        ensure!(args.iter().all(Value::is_string), "Expected text arguments");
        let parent = |id: &str| -> Result<Value> {
            ensure!(id == "root" || valid_id(id), "Use a group ID or root");
            Ok(json!(if id == "root" { "" } else { id }))
        };
        let mut edit = json!({"action":action,"id":key});
        match (action, args.as_slice()) {
            ("rename", [name]) => edit["name"] = name.clone(),
            ("group", [name] | [name, _]) => {
                edit["parent"] = parent(key)?;
                edit["name"] = name.clone();
                edit["id"] = args.get(1).cloned().unwrap_or_default();
                if args.len() == 2 {
                    ensure!(valid_id(text(&edit, "id")), "Invalid item ID");
                }
            }
            ("move", [dest] | [dest, _]) => {
                edit["parent"] = parent(dest.as_str().unwrap())?;
                edit["before"] = args.get(1).cloned().unwrap_or_default();
            }
            ("ungroup", []) => (),
            _ => bail!("Invalid {action} arguments. Run operator help for syntax."),
        }
        let created = self.edit(&edit)?;
        let id = if action == "group" {
            created.as_str()
        } else {
            key
        };
        Ok(json!({"action":action,"id":id,"item":self.0.iter().find(|row|row["id"]==id)}))
    }
    pub fn edit(&mut self, m: &Value) -> Result<String> {
        let action = text(m, "action");
        let parent = text(m, "parent");
        let id = text(m, "id");
        let name = text(m, "name").trim();
        if matches!(action, "rename" | "group") {
            ensure!(
                !name.is_empty() && name.chars().count() <= 100,
                "Invalid name"
            )
        }
        if action == "rename" {
            let i = self.pos(id)?;
            self.0[i]["name"] = json!(name);
            return Ok(String::new());
        }
        if action == "ungroup" {
            ensure!(self.0[self.pos(id)?]["group"] == true, "Unknown group");
            self.remove(id);
            return Ok(String::new());
        }
        ensure!(matches!(action, "group" | "move"), "Unknown layout action");
        self.check(parent)?;
        let before = m["before"].as_str();
        if let Some(b) = before {
            ensure!(
                self.0[self.pos(b)?]["parent"] == parent,
                "Destination changed"
            )
        }
        if action == "move" || !id.is_empty() {
            self.pos(id)?;
            let mut p = parent;
            while !p.is_empty() {
                ensure!(p != id, "Cannot move a group inside itself");
                p = text(&self.0[self.pos(p)?], "parent")
            }
        }
        let mut item = if action == "group" {
            ensure!(
                self.0.iter().filter(|v| v["group"] == true).count() < 100,
                "Group limit reached"
            );
            json!({"group":true,"id":uuid(),"name":name})
        } else {
            if before == Some(id) {
                return Ok(id.into());
            }
            let i = self.pos(id)?;
            self.0.remove(i)
        };
        item["parent"] = json!(parent);
        let key = text(&item, "id").to_owned();
        let at = before
            .map(|b| self.pos(b))
            .transpose()?
            .unwrap_or(self.0.len());
        self.0.insert(at, item);
        if action == "group" && !id.is_empty() {
            let i = self.pos(id)?;
            let mut row = self.0.remove(i);
            row["parent"] = json!(key);
            self.0.push(row)
        }
        Ok(key)
    }
}
